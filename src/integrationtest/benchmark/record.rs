//! One server asked every question about one project, and its answers
//! written down.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::prepare::ServerCommand;
use super::probe::{Method, Probe};
use crate::integrationtest::clock::millis_between;
use crate::integrationtest::server::{FAILED, OnError, OpenProgress, Session, failure};

/// How long one request may take on a real project, unless
/// `JDTLS_COMPAT_PATIENCE` says otherwise (seconds).
fn patience() -> Duration {
    let seconds = std::env::var("JDTLS_COMPAT_PATIENCE")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(10);
    Duration::from_secs(seconds)
}
/// How often a slow question says it is still waiting.
const STILL_WAITING: Duration = Duration::from_secs(5);
/// How long a server may take to import a project before it is asked
/// anyway.
const IMPORT_DEADLINE: Duration = Duration::from_secs(15 * 60);

/// What one server answered about one project.
#[derive(Serialize, Deserialize)]
pub(super) struct Recording {
    pub(super) server: String,
    pub(super) repo: String,
    pub(super) commit: String,
    /// The JDK the project was built and the server run on
    /// ([`super::jdk::Jdk::describe`]); empty in a recording made before
    /// it was chosen per project.
    #[serde(default)]
    pub(super) jdk: String,
    /// Whether the server said it had imported the project before the
    /// deadline.
    pub(super) ready: bool,
    /// How long the harness waited before the first question: the startup,
    /// its own quiet wait and the index. The report shows [`Startup`].
    pub(super) import_seconds: f64,
    /// Missing in a recording made before the times were measured this way.
    #[serde(default)]
    pub(super) startup: Option<Startup>,
    pub(super) answers: Vec<Answer>,
    #[serde(default)]
    pub(super) documents: Vec<DocumentMessage>,
    /// The definitions asked at once after a `didOpen`
    /// ([`open_then_define`]). `None` in a recording made before they were
    /// asked.
    #[serde(default)]
    pub(super) open_then_definition: Option<Vec<Answer>>,
}

/// How long the server took to start, in milliseconds.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub(super) struct Startup {
    /// From the start of the process until the server was done: until the
    /// last message arrived before the quiet the harness waits for, without
    /// that quiet. `None` when it did not become ready and quiet before the
    /// deadline, and in a recording made before this was measured.
    #[serde(default)]
    pub(super) settled_ms: Option<f64>,
    /// The same until the last of its ready messages arrived. A server can
    /// go on building after it (jdtls does).
    pub(super) ready_ms: Option<f64>,
    /// How long the `workspace/symbol` asked after that quiet took: what
    /// was left of the indexing by then.
    pub(super) index_ms: Option<f64>,
}

/// A message about a document that asks nothing, whose cost would
/// otherwise fall on the next question.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(super) enum Message {
    Opened,
    TakenBack,
    Closed,
}

impl Message {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Opened => "didOpen",
            Self::TakenBack => "didChange that takes an edit back",
            Self::Closed => "didClose",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct DocumentMessage {
    pub(super) message: Message,
    /// The file, or the question whose edit is taken back.
    pub(super) of: String,
    /// From the message until the server answered [`PING`].
    pub(super) millis: Option<f64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Answer {
    pub(super) probe: Probe,
    /// The answer written down as the cases write it ([`Kind::written`]):
    /// the server's own JSON on one line, the project's directory masked.
    /// A question that failed holds what the server said.
    pub(super) answer: String,
    /// The text of the line a completion is asked on, as edited: what the
    /// comparison needs of the file, which is gone by then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cursor_line: Option<String>,
    /// See [`latency`] and [`open_then_define`]. `None` when there is no honest time, and in a
    /// recording made before the times were measured this way.
    #[serde(default)]
    pub(super) latency_ms: Option<f64>,
    /// How long the server took to resolve each item of a completion, in
    /// milliseconds. `None` when it left one unanswered or refused one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) resolve_ms: Option<Vec<f64>>,
    /// What the server said where it failed with an internal error
    /// instead of answering: such a question of jdtls's is not compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) failed: Option<String>,
}

impl Recording {
    pub(super) fn load(path: &Path) -> Option<Self> {
        serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
    }

    pub(super) fn save(&self, path: &Path) {
        let json = serde_json::to_string_pretty(self).expect("a recording serializes");
        std::fs::write(path, json).expect("the recording is writable");
    }

    /// Whether this recording answers `probes` about the project at `commit`
    /// on `jdk`, with its times. One from before the times were measured
    /// this way has none, so the server is asked again.
    pub(super) fn is_reusable(&self, commit: &str, jdk: &str, probes: &[Probe]) -> bool {
        let answers = |answers: &[Answer], probes: &[&Probe]| {
            answers.len() == probes.len()
                && answers
                    .iter()
                    .zip(probes)
                    .all(|(answer, probe)| answer.probe.id == probe.id)
        };
        self.startup
            .is_some_and(|startup| startup.settled_ms.is_some())
            && self.commit == commit
            && self.jdk == jdk
            && answers(&self.answers, &probes.iter().collect::<Vec<_>>())
            && self
                .open_then_definition
                .as_ref()
                .is_some_and(|opened| answers(opened, &asked_after_open(probes)))
    }
}

/// How many definitions are asked at once after a `didOpen`, per file.
pub(super) const OPENS_PER_FILE: usize = 3;

/// The definition questions that are asked again at once after a `didOpen`:
/// up to [`OPENS_PER_FILE`] of each file, evenly spaced, so with the usual
/// budget they are a call, a type and a field. The same for every server.
fn asked_after_open(probes: &[Probe]) -> Vec<&Probe> {
    let mut by_file: BTreeMap<&str, Vec<&Probe>> = BTreeMap::new();
    for probe in probes {
        if probe.method == Method::Definition && probe.edit.is_none() {
            by_file.entry(&probe.file).or_default().push(probe);
        }
    }
    by_file
        .into_values()
        .flat_map(|questions| {
            let count = questions.len().min(OPENS_PER_FILE);
            (0..count).map(move |index| questions[index * questions.len() / count])
        })
        .collect()
}

/// Which server is asked, and how it says it has read the project.
pub(super) struct Server {
    pub(super) name: &'static str,
    pub(super) command: ServerCommand,
    /// Arguments added for this project (jdtls's `-data`).
    pub(super) extra_arguments: Vec<String>,
    /// The texts of the messages that mean "the project is read", and how
    /// long the server must stay quiet after one.
    pub(super) ready_markers: &'static [(&'static str, Duration)],
    /// Whether a progress it left open means that it is not ready yet.
    pub(super) open_progress: OpenProgress,
    /// The process's `JAVA_HOME` and `PATH` ([`super::jdk::Selection`]):
    /// every server of a project runs on the same JDK.
    pub(super) environment: Vec<(String, String)>,
    /// What the JDK is called in the recording.
    pub(super) jdk: String,
}

/// How an open progress is read for jdtls and the Kotlin LSP: not at all.
/// Their progress is no sign that can be relied on: jdtls reports on tokens
/// it never began (3 to 13 times per start), and the Kotlin LSP begins an
/// "Indexing" again and again after it is ready. The quiet is enough for
/// them. In traces of jsoup, eladmin and a small Maven project, they were
/// silent with a progress open for at most 4.1 s and 7.6 s, and the quiet
/// that applied then was longer or had not started.
pub(super) const REFERENCE_PROGRESS: OpenProgress = OpenProgress::Ignored;

/// jdtls says `ServiceReady` once the import and the first build are done.
pub(in crate::integrationtest) const JDTLS_READY: &[(&str, Duration)] =
    &[("ServiceReady", Duration::from_secs(5))];

/// The Kotlin LSP says so itself: after it has indexed what it imported it
/// sends `intellij/ready-for-test`. Only that means "ready". The earlier
/// `intellij/workspaceImportState` with phase `FINISHED` says only that the
/// Gradle or Maven import is done: the `$/progress` "Indexing" is still open
/// then, and the server says nothing for up to half a minute (konsist). A
/// question asked then gets an empty answer, or a definition in a decompiled
/// class file or in `kotlin_builtins` instead of the source. The sources of
/// the libraries and the JDK answer only after the indexing ends (minutes on
/// a large project).
pub(in crate::integrationtest) const KOTLIN_LSP_READY: &[(&str, Duration)] =
    &[("intellij/ready-for-test", Duration::from_secs(5))];

/// javak-lsp logs the end of its dependency sync. A project whose sync is
/// up to date says only that its libraries are indexed; a longer quiet
/// after that leaves room for a sync that is still coming.
///
/// Libraries without (all their) sources are decompiled after the sync:
/// the first time, that takes minutes and says nothing until it is done.
///
/// A sync that takes long also says nothing: the only sign of it is the
/// progress "Resolving dependencies", which ends with "Ready". So javak-lsp
/// is asked with [`OpenProgress::HoldsReady`]. A cold sync of eladmin took
/// 31 s in a trace, longer than the quiet after "library indexing done".
pub(super) const JAVAK_READY: &[(&str, Duration)] = &[
    ("dependencies synced", Duration::from_secs(3)),
    ("dependency sync failed", Duration::from_secs(3)),
    ("library indexing done", Duration::from_secs(30)),
    ("decompiling the libraries", Duration::from_secs(15 * 60)),
    ("libraries decompiled", Duration::from_secs(3)),
];

/// A request no server knows: jdtls, the Kotlin LSP and javak-lsp all
/// answer it with an error. javak-lsp answers it only when the work of the
/// messages before it is done (measured: 127 ms after a change of jsoup's
/// `Tokeniser.java`, 0.2 ms without one), so the answer says how long a
/// document message blocks the server. It names no file and asks for no
/// analysis, so it warms nothing up for the next question.
const PING: &str = "javak-benchmark/ping";

/// How long a server must say nothing before a file is opened again, and
/// how long that is waited for.
pub(super) const QUIET_BEFORE_OPEN: Duration = Duration::from_secs(1);
const QUIET_DEADLINE: Duration = Duration::from_secs(10);

pub(super) async fn record(
    server: &Server,
    repo: &str,
    commit: &str,
    project: &Path,
    probes: &[Probe],
    log: &Path,
) -> Recording {
    eprintln!(
        "  {}: starting, its own log goes to {}",
        server.name,
        log.display()
    );
    let stderr = std::fs::File::create(log).expect("the log is writable");
    let mut arguments = server.command.arguments.clone();
    arguments.extend(server.extra_arguments.iter().cloned());
    let session = Session::spawn_in_project(
        &server.command.program,
        &arguments,
        project,
        stderr.into(),
        patience(),
        &server.environment,
    )
    .await;
    converse(session, server, repo, commit, project, probes).await
}

/// Everything [`record`] says to a server that is running.
async fn converse(
    mut session: Session,
    server: &Server,
    repo: &str,
    commit: &str,
    project: &Path,
    probes: &[Probe],
) -> Recording {
    let ready = session
        .wait_until_ready(
            server.name,
            server.ready_markers,
            server.open_progress,
            tokio::time::Instant::now() + IMPORT_DEADLINE,
        )
        .await;
    // A search answers from what is indexed so far: jdtls indexes the JDK
    // and the libraries in the background after it says it is ready, and
    // a reference search asked meanwhile misses their uses. A workspace
    // symbol search waits for every index (WAIT_UNTIL_READY_TO_SEARCH), so
    // one is asked first and every question is answered from the whole
    // index, the same way each run. Its time is shown beside the startup.
    session.clock.take_exchanges();
    session
        .request_by(
            "workspace/symbol",
            json!({"query": "Object"}),
            tokio::time::Instant::now() + IMPORT_DEADLINE,
        )
        .await;
    let index_ms = session
        .clock
        .take_exchanges()
        .last()
        .and_then(|asked| millis_between(asked.sent, asked.answered?));
    let since_start = |at: Option<tokio::time::Instant>| {
        at.filter(|_| ready)
            .and_then(|at| millis_between(session.clock.started, at))
    };
    let startup = Startup {
        settled_ms: since_start(session.clock.settled),
        ready_ms: since_start(session.clock.ready),
        index_ms,
    };
    let import_seconds = session.clock.started.elapsed().as_secs_f64();
    eprintln!(
        "  {}: {}, asked after {import_seconds:.1}s; diagnostics are {}",
        server.name,
        match (startup.settled_ms, startup.ready_ms) {
            (Some(settled), Some(ready)) => format!(
                "started in {:.1}s, said ready after {:.1}s",
                settled / 1000.0,
                ready / 1000.0
            ),
            _ => "not ready, asking anyway".to_owned(),
        },
        if session.pulls_diagnostics() {
            "pulled"
        } else {
            "pushed"
        }
    );

    let mut by_file: BTreeMap<&str, Vec<&Probe>> = BTreeMap::new();
    for probe in probes {
        by_file.entry(&probe.file).or_default().push(probe);
    }
    let mut answers = Vec::new();
    let mut documents = Vec::new();
    let mut pings = true;
    let files = by_file.len();
    for (index, (file, probes)) in by_file.into_iter().enumerate() {
        eprintln!(
            "  {}: [{}/{files}] {} questions about {file}",
            server.name,
            index + 1,
            probes.len()
        );
        let started = Instant::now();
        let text = std::fs::read_to_string(project.join(file)).unwrap_or_default();
        session.open_document(file, &text).await;
        documents.push(DocumentMessage {
            message: Message::Opened,
            of: file.to_owned(),
            millis: until_it_answers(&mut session, &mut pings).await,
        });
        let mut version = 1;
        let count = probes.len();
        for (number, probe) in probes.into_iter().enumerate() {
            let asked = Instant::now();
            let edited = probe.edit.as_ref().map(|edit| edit.apply(&text));
            if let Some(edited) = &edited {
                version += 1;
                session.change_document(file, version, edited).await;
            }
            let current = edited.as_deref().unwrap_or(&text);
            let answer = {
                let asking = ask(&mut session, probe, current);
                tokio::pin!(asking);
                let mut ticker = tokio::time::interval_at(
                    tokio::time::Instant::now() + STILL_WAITING,
                    STILL_WAITING,
                );
                loop {
                    tokio::select! {
                        answer = &mut asking => break answer,
                        _ = ticker.tick() => eprintln!(
                            "      [{}] still waiting on {} ({}s)",
                            server.name,
                            probe.id,
                            asked.elapsed().as_secs()
                        ),
                    }
                }
            };
            // Taken before the answer is written down, which resolves the
            // items of a completion with requests of its own.
            let latency_ms = latency(&mut session, probe, number == 0);
            let (written, failed) = written_down(&mut session, probe, answer).await;
            let resolve_ms = resolve_times(&mut session, probe);
            let cursor_line = (probe.method == Method::Completion).then(|| {
                current
                    .lines()
                    .nth(probe.line as usize)
                    .unwrap_or_default()
                    .to_owned()
            });
            if edited.is_some() {
                version += 1;
                session.change_document(file, version, &text).await;
                documents.push(DocumentMessage {
                    message: Message::TakenBack,
                    of: probe.id.clone(),
                    millis: until_it_answers(&mut session, &mut pings).await,
                });
            }
            eprintln!(
                "      [{}] {}/{count} {} {} → {}",
                server.name,
                number + 1,
                latency_ms
                    .map_or_else(|| "(no time)".to_owned(), |millis| format!("{millis:.1}ms")),
                probe.id,
                preview(&written)
            );
            answers.push(Answer {
                probe: probe.clone(),
                answer: written.trim_end().to_owned(),
                cursor_line,
                latency_ms,
                resolve_ms,
                failed,
            });
        }
        session.close_document(file).await;
        documents.push(DocumentMessage {
            message: Message::Closed,
            of: file.to_owned(),
            millis: until_it_answers(&mut session, &mut pings).await,
        });
        eprintln!(
            "  {}: [{}/{files}] answered in {:.1}s",
            server.name,
            index + 1,
            started.elapsed().as_secs_f64()
        );
    }
    // Last, so that these opens change nothing about the questions above.
    let mut open_then_definition = Vec::new();
    let mut pings = true;
    for probe in asked_after_open(probes) {
        let text = std::fs::read_to_string(project.join(&probe.file)).unwrap_or_default();
        let answer = open_then_define(&mut session, probe, &text, &mut pings).await;
        eprintln!(
            "      [{}] {} open, then {} → {}",
            server.name,
            answer
                .latency_ms
                .map_or_else(|| "(no time)".to_owned(), |millis| format!("{millis:.1}ms")),
            probe.id,
            preview(&answer.answer)
        );
        open_then_definition.push(answer);
    }
    session.shutdown().await;
    Recording {
        server: server.name.to_owned(),
        repo: repo.to_owned(),
        commit: commit.to_owned(),
        jdk: server.jdk.clone(),
        ready,
        import_seconds,
        startup: Some(startup),
        answers,
        documents,
        open_then_definition: Some(open_then_definition),
    }
}

/// Opens the file of `probe`, a definition, and asks it at once: what a
/// user waits for who opens a file and goes to a definition. The time runs
/// from just before the `didOpen` is written until the answer arrived, and
/// no [`PING`] is between the two messages, so all work after the open
/// that delays the answer is in it. The `definition` questions are asked
/// only after the ping.
///
/// The file is closed before and after. It was open before in this session
/// (its questions were asked), so this is never its first open. If the
/// server does not settle first, older work can be in the time, so the
/// question is asked and has no time.
async fn open_then_define(
    session: &mut Session,
    probe: &Probe,
    text: &str,
    pings: &mut bool,
) -> Answer {
    let settled = until_it_answers(session, pings).await.is_some()
        && session
            .is_quiet(
                QUIET_BEFORE_OPEN,
                tokio::time::Instant::now() + QUIET_DEADLINE,
            )
            .await;
    session.clock.take_exchanges();
    session.open_document(&probe.file, text).await;
    let opened = session.clock.document_sent;
    let answer = ask(session, probe, text).await;
    let answered = session
        .clock
        .take_exchanges()
        .last()
        .and_then(|asked| asked.answered);
    let latency_ms = opened
        .filter(|_| settled)
        .zip(answered)
        .and_then(|(opened, answered)| millis_between(opened, answered));
    let (written, failed) = written_down(session, probe, answer).await;
    session.close_document(&probe.file).await;
    Answer {
        probe: probe.clone(),
        answer: written.trim_end().to_owned(),
        cursor_line: None,
        latency_ms,
        resolve_ms: None,
        failed,
    }
}

/// `answer` as it is recorded, and what the server said if it failed.
async fn written_down(
    session: &mut Session,
    probe: &Probe,
    answer: Value,
) -> (String, Option<String>) {
    if let Some(said) = failure(&answer).map(str::to_owned) {
        return (answer.to_string(), Some(said));
    }
    let kind = probe.method.kind();
    let written = kind.nothing_alike(kind.written(session, answer).await);
    (written, None)
}

/// How long the server took over `probe`, just asked, in milliseconds.
///
/// It ends when the answer arrived: the last answer of a hierarchy's three
/// requests, and the last push for the file where diagnostics are pushed.
/// The quiet the harness waits for after a push is not in it.
///
/// It starts when the request was sent, with two exceptions that hold for
/// every server:
///
/// - After an edit it starts when the `didChange` was sent, because the
///   user waits for that too.
/// - Diagnostics answer a text and not a request, and a push has no
///   request, so they start when the text was sent: the `didChange`, or the
///   `didOpen` for the file as it is. That push can arrive before the
///   harness gets to the question, and still has its true time.
///
/// `None`, never 0, when a request was not answered, when the last push is
/// older than the edit, or when diagnostics without an edit are not the
/// `first` question about the file (the time of the questions before them
/// would be in it).
fn latency(session: &mut Session, probe: &Probe, first: bool) -> Option<f64> {
    let exchanges = session.clock.take_exchanges();
    let diagnostics = probe.method == Method::Diagnostics;
    let from = if probe.edit.is_some() || (diagnostics && first) {
        session.clock.document_sent?
    } else if diagnostics {
        return None;
    } else {
        exchanges.first()?.sent
    };
    let until = if diagnostics && !session.pulls_diagnostics() {
        session.diagnostics_arrived(&probe.file)?
    } else {
        exchanges.last()?.answered?
    };
    millis_between(from, until)
}

/// How long each item of the completion just written down took to resolve.
fn resolve_times(session: &mut Session, probe: &Probe) -> Option<Vec<f64>> {
    let exchanges = session.clock.take_exchanges();
    if probe.method != Method::Completion {
        return None;
    }
    exchanges
        .iter()
        .map(|asked| {
            let answered = asked.answered.filter(|_| !asked.refused)?;
            millis_between(asked.sent, answered)
        })
        .collect()
}

/// From the document message just sent until the server answers [`PING`],
/// in milliseconds. A server that leaves one unanswered is not asked again:
/// each would cost the whole patience.
async fn until_it_answers(session: &mut Session, pings: &mut bool) -> Option<f64> {
    if !*pings {
        return None;
    }
    let sent = session.clock.document_sent?;
    session.clock.take_exchanges();
    let deadline = tokio::time::Instant::now() + patience();
    session.request_by(PING, json!({}), deadline).await;
    let answered = session.clock.take_exchanges().last()?.answered;
    *pings = answered.is_some();
    millis_between(sent, answered?)
}

/// An answer in a few words: its start.
fn preview(answer: &str) -> String {
    let answer = answer.trim_end();
    let shown: String = answer.chars().take(80).collect();
    if shown.len() < answer.len() {
        format!("{shown}…")
    } else {
        shown
    }
}

/// The server's answer to `probe`, as JSON; the two hierarchies already as
/// the cases record them, since each takes three requests.
async fn ask(session: &mut Session, probe: &Probe, text: &str) -> Value {
    if probe.method == Method::Diagnostics {
        // Asked the way an editor asks each server: pulled from one that
        // answers `textDocument/diagnostic` (javak-lsp), else the last
        // push once the file has settled (jdtls). Both read as the same
        // list of diagnostics.
        if session.pulls_diagnostics() {
            let document = json!({"textDocument": {"uri": session.uri(&probe.file)}});
            let report = request(session, "textDocument/diagnostic", document).await;
            return report.get("items").cloned().unwrap_or(Value::Null);
        }
        return session
            .pushed_diagnostics(&probe.file, |published| !published.is_null())
            .await;
    }
    let params = params(session, probe, text);
    let answer = request(session, probe.method.lsp(), params).await;
    match probe.method {
        Method::CallHierarchy => {
            hierarchy(
                session,
                &answer,
                "callHierarchy",
                ["incomingCalls", "outgoingCalls"],
            )
            .await
        }
        Method::TypeHierarchy => {
            hierarchy(
                session,
                &answer,
                "typeHierarchy",
                ["supertypes", "subtypes"],
            )
            .await
        }
        _ => answer,
    }
}

/// The server's answer to one request. No answer within [`patience`] is
/// no answer at all, recorded as a failure like an internal error: a
/// question jdtls did not answer has nothing to compare with.
async fn request(session: &mut Session, method: &str, params: Value) -> Value {
    let asked = Instant::now();
    let answer = session
        .request_until(method, params, OnError::AnswerNothingUnlessItFailed, |_| {
            true
        })
        .await;
    if answer.is_null() && asked.elapsed() >= patience() {
        return json!({ FAILED: format!("no answer within {}s", patience().as_secs()) });
    }
    answer
}

fn params(session: &Session, probe: &Probe, text: &str) -> Value {
    let document = json!({"uri": session.uri(&probe.file)});
    let position = json!({"line": probe.line, "character": probe.character});
    match probe.method {
        Method::DocumentSymbol
        | Method::FoldingRange
        | Method::SemanticTokens
        | Method::CodeLens => json!({"textDocument": document}),
        Method::Formatting => json!({
            "textDocument": document,
            "options": {"tabSize": 4, "insertSpaces": true},
        }),
        Method::InlayHint => json!({
            "textDocument": document,
            "range": {
                "start": {"line": 0, "character": 0},
                "end": {"line": text.lines().count(), "character": 0},
            },
        }),
        Method::CodeAction => json!({
            "textDocument": document,
            "range": {"start": position, "end": position},
            "context": {"diagnostics": []},
        }),
        Method::SelectionRange => json!({"textDocument": document, "positions": [position]}),
        Method::WorkspaceSymbol => json!({"query": probe.word}),
        Method::References => json!({
            "textDocument": document,
            "position": position,
            "context": {"includeDeclaration": true},
        }),
        Method::Rename => json!({
            "textDocument": document,
            "position": position,
            "newName": format!("{}Renamed", probe.word),
        }),
        Method::Completion => json!({
            "textDocument": document,
            "position": position,
            "context": {"triggerKind": if probe.word.is_empty() { 2 } else { 1 },
                        "triggerCharacter": "."},
        }),
        _ => json!({"textDocument": document, "position": position}),
    }
}

/// What the cases record of a hierarchy: `{"items": [...], "<direction>":
/// [...]}`, the prepared items and, for the first one, what is above and
/// below it. A request that failed is the answer.
async fn hierarchy(
    session: &mut Session,
    prepared: &Value,
    prefix: &str,
    directions: [&str; 2],
) -> Value {
    if failure(prepared).is_some() {
        return prepared.clone();
    }
    let mut answer = json!({"items": prepared.clone()});
    let first = match prepared {
        Value::Array(items) => items.first().cloned(),
        Value::Null => None,
        single => Some(single.clone()),
    };
    if let Some(item) = first {
        for direction in directions {
            let found = request(
                session,
                &format!("{prefix}/{direction}"),
                json!({"item": item}),
            )
            .await;
            if failure(&found).is_some() {
                return found;
            }
            answer[direction] = found;
        }
    }
    answer
}

#[cfg(test)]
#[path = "record_tests.rs"]
mod tests;
