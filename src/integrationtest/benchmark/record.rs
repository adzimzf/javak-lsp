//! One server asked every question about one project, and its answers
//! written down.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::prepare::ServerCommand;
use super::probe::{Method, Probe};
use crate::integrationtest::server::{FAILED, OnError, Session, failure};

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
    pub(super) import_seconds: f64,
    pub(super) answer_seconds: f64,
    pub(super) answers: Vec<Answer>,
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
    pub(super) millis: u64,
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
    /// The process's `JAVA_HOME` and `PATH` ([`super::jdk::Selection`]):
    /// every server of a project runs on the same JDK.
    pub(super) environment: Vec<(String, String)>,
    /// What the JDK is called in the recording.
    pub(super) jdk: String,
}

/// jdtls says `ServiceReady` once the import and the first build are done.
pub(in crate::integrationtest) const JDTLS_READY: &[(&str, Duration)] =
    &[("ServiceReady", Duration::from_secs(5))];

/// The Kotlin LSP says so itself: after the Gradle or Maven import it sends
/// `intellij/workspaceImportState` with phase `FINISHED`, and once it has
/// indexed what it imported, `intellij/ready-for-test` (in a run, a few
/// seconds later). Its indexing is reported as `$/progress`, which keeps
/// the quiet from starting while there is more to do.
pub(in crate::integrationtest) const KOTLIN_LSP_READY: &[(&str, Duration)] = &[
    (
        "intellij/workspaceImportState FINISHED",
        Duration::from_secs(15),
    ),
    ("intellij/ready-for-test", Duration::from_secs(5)),
];

/// javak-lsp logs the end of its dependency sync. A project whose sync is
/// up to date says only that its libraries are indexed; a longer quiet
/// after that leaves room for a sync that is still coming.
///
/// Libraries without (all their) sources are decompiled after the sync:
/// the first time, that takes minutes and says nothing until it is done.
pub(super) const JAVAK_READY: &[(&str, Duration)] = &[
    ("dependencies synced", Duration::from_secs(3)),
    ("dependency sync failed", Duration::from_secs(3)),
    ("library indexing done", Duration::from_secs(30)),
    ("decompiling the libraries", Duration::from_secs(15 * 60)),
    ("libraries decompiled", Duration::from_secs(3)),
];

pub(super) async fn record(
    server: &Server,
    repo: &str,
    commit: &str,
    project: &Path,
    probes: &[Probe],
    log: &Path,
) -> Recording {
    let started = Instant::now();
    eprintln!(
        "  {}: starting, its own log goes to {}",
        server.name,
        log.display()
    );
    let stderr = std::fs::File::create(log).expect("the log is writable");
    let mut arguments = server.command.arguments.clone();
    arguments.extend(server.extra_arguments.iter().cloned());
    let mut session = Session::spawn_in_project(
        &server.command.program,
        &arguments,
        project,
        stderr.into(),
        patience(),
        &server.environment,
    )
    .await;
    let ready = session
        .wait_until_ready(
            server.name,
            server.ready_markers,
            tokio::time::Instant::now() + IMPORT_DEADLINE,
        )
        .await;
    // A search answers from what is indexed so far: jdtls indexes the JDK
    // and the libraries in the background after it says it is ready, and
    // a reference search asked meanwhile misses their uses. A workspace
    // symbol search waits for every index (WAIT_UNTIL_READY_TO_SEARCH), so
    // one is asked first and every question is answered from the whole
    // index, the same way each run. Its time counts as importing.
    session
        .request_by(
            "workspace/symbol",
            json!({"query": "Object"}),
            tokio::time::Instant::now() + IMPORT_DEADLINE,
        )
        .await;
    let import_seconds = started.elapsed().as_secs_f64();
    eprintln!(
        "  {}: {} in {import_seconds:.1}s; diagnostics are {}",
        server.name,
        if ready {
            "ready"
        } else {
            "not ready, asking anyway"
        },
        if session.pulls_diagnostics() {
            "pulled"
        } else {
            "pushed"
        }
    );

    let answered = Instant::now();
    let mut by_file: BTreeMap<&str, Vec<&Probe>> = BTreeMap::new();
    for probe in probes {
        by_file.entry(&probe.file).or_default().push(probe);
    }
    let mut answers = Vec::new();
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
            let failed = failure(&answer).map(str::to_owned);
            let written = match &failed {
                Some(_) => answer.to_string(),
                None => {
                    let kind = probe.method.kind();
                    kind.nothing_alike(kind.written(&mut session, answer).await)
                }
            };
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
            }
            let took = asked.elapsed();
            eprintln!(
                "      [{}] {}/{count} {:.1}s {} → {}",
                server.name,
                number + 1,
                took.as_secs_f64(),
                probe.id,
                preview(&written)
            );
            answers.push(Answer {
                probe: probe.clone(),
                answer: written.trim_end().to_owned(),
                cursor_line,
                millis: took.as_millis() as u64,
                failed,
            });
        }
        session.close_document(file).await;
        eprintln!(
            "  {}: [{}/{files}] answered in {:.1}s",
            server.name,
            index + 1,
            started.elapsed().as_secs_f64()
        );
    }
    session.shutdown().await;
    Recording {
        server: server.name.to_owned(),
        repo: repo.to_owned(),
        commit: commit.to_owned(),
        jdk: server.jdk.clone(),
        ready,
        import_seconds,
        answer_seconds: answered.elapsed().as_secs_f64(),
        answers,
    }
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
