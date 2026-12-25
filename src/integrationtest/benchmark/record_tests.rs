//! The times of a recording, checked against a server whose every delay is
//! known: it runs in the test, over a pair of pipes, and takes one message
//! after the other.
//!
//! A delay is a lower limit that a busy machine can only stretch, so each
//! time is checked from below exactly and from above only against the wait
//! that must not be in it, which is many times longer.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{
    AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, DuplexStream, ReadHalf, WriteHalf,
    duplex, split,
};
use tokio::time::{Instant, sleep};
use tower_lsp::lsp_types::Url;

use super::*;
use crate::integrationtest::benchmark::probe::Edit;
use crate::integrationtest::clock::Clock;

const FILE: &str = "A.java";
const READY_AFTER: u64 = 150;
/// How long it goes on talking after it said it is ready.
const TALKS: u64 = 600;
/// The quiet after its last message.
const QUIET: u64 = 1500;
const MARKERS: &[(&str, Duration)] = &[("ServiceReady", Duration::from_millis(QUIET))];
const INDEX: u64 = 120;
/// How long a `didOpen` or `didChange` keeps the server busy.
const READS: u64 = 80;
/// How long after that it pushes the diagnostics.
const PUSHES_AFTER: u64 = 60;
const ANSWERS: u64 = 40;
/// How long the resolve of one of the three items takes.
const RESOLVES: u64 = 300;
/// The quiet that ends a wait for pushed diagnostics, in `server.rs`.
const PUSH_QUIET: f64 = 3000.0;

type Output = std::sync::Arc<tokio::sync::Mutex<WriteHalf<DuplexStream>>>;

async fn say(output: &Output, message: Value) {
    let body = message.to_string();
    let frame = format!("Content-Length: {}\r\n\r\n{body}", body.len());
    let _ = output.lock().await.write_all(frame.as_bytes()).await;
}

async fn next(input: &mut BufReader<ReadHalf<DuplexStream>>) -> Option<Value> {
    let mut header = String::new();
    input.read_line(&mut header).await.ok()?;
    let length = header
        .trim()
        .strip_prefix("Content-Length: ")?
        .parse()
        .ok()?;
    input.read_line(&mut header).await.ok()?;
    let mut body = vec![0; length];
    input.read_exact(&mut body).await.ok()?;
    serde_json::from_slice(&body).ok()
}

/// `opens` is how long a `didOpen` keeps it busy.
async fn serve(stream: DuplexStream, pulls: bool, opens: u64) {
    let (input, output) = split(stream);
    let mut input = BufReader::new(input);
    let output = Output::new(output.into());
    let wait = |millis| sleep(Duration::from_millis(millis));
    while let Some(message) = next(&mut input).await {
        let method = message["method"].as_str().unwrap_or_default();
        if matches!(method, "textDocument/didOpen" | "textDocument/didChange") {
            let opened = method == "textDocument/didOpen";
            wait(if opened { opens } else { READS }).await;
            if !pulls {
                let (output, uri) = (
                    output.clone(),
                    message["params"]["textDocument"]["uri"].clone(),
                );
                tokio::spawn(async move {
                    sleep(Duration::from_millis(PUSHES_AFTER)).await;
                    say(
                        &output,
                        json!({"method": "textDocument/publishDiagnostics",
                               "params": {"uri": uri, "diagnostics": []}}),
                    )
                    .await;
                });
            }
        }
        if method == "initialized" {
            wait(READY_AFTER).await;
            say(
                &output,
                json!({"method": "language/status",
                       "params": {"type": "ServiceReady", "message": "ServiceReady"}}),
            )
            .await;
            for _ in 0..4 {
                wait(TALKS / 4).await;
                say(
                    &output,
                    json!({"method": "$/progress",
                           "params": {"value": {"kind": "report", "message": "Building"}}}),
                )
                .await;
            }
        }
        let Some(id) = message.get("id") else {
            continue;
        };
        let result = match method {
            "initialize" if pulls => json!({"capabilities": {"diagnosticProvider": {}}}),
            "initialize" => json!({"capabilities": {}}),
            "workspace/symbol" => {
                wait(INDEX).await;
                json!([])
            }
            "textDocument/completion" => {
                wait(ANSWERS).await;
                json!([{"label": "a"}, {"label": "b"}, {"label": "c"}])
            }
            "completionItem/resolve" => {
                wait(RESOLVES).await;
                message["params"].clone()
            }
            "textDocument/diagnostic" => {
                wait(ANSWERS).await;
                json!({"kind": "full", "items": []})
            }
            "textDocument/definition" => {
                wait(ANSWERS).await;
                json!([{"uri": "file:///B.java", "range": {}}])
            }
            "textDocument/prepareCallHierarchy" => {
                wait(ANSWERS).await;
                json!([{"name": "a"}])
            }
            "textDocument/hover"
            | "callHierarchy/incomingCalls"
            | "callHierarchy/outgoingCalls" => {
                wait(ANSWERS).await;
                Value::Null
            }
            "shutdown" => Value::Null,
            _ => {
                let error = json!({"code": -32601, "message": "method not found"});
                say(&output, json!({"id": id, "error": error})).await;
                continue;
            }
        };
        say(&output, json!({"id": id, "result": result})).await;
    }
}

fn question(id: &str, method: Method, edited: bool) -> Probe {
    Probe {
        id: id.to_owned(),
        file: FILE.to_owned(),
        method,
        line: 0,
        character: 0,
        word: "a".to_owned(),
        edit: edited.then(|| Edit {
            start: 0,
            end: 0,
            text: " ".to_owned(),
            note: "a space added".to_owned(),
        }),
    }
}

/// The recording of `probes`, asked of the server above.
fn recorded(pulls: bool, probes: &[Probe]) -> Recording {
    recorded_with(pulls, READS, probes)
}

fn recorded_with(pulls: bool, opens: u64, probes: &[Probe]) -> Recording {
    let project = tempfile::tempdir().expect("a temporary directory");
    std::fs::write(project.path().join(FILE), "class A {}\n").expect("the file is writable");
    let server = Server {
        name: "fake",
        command: ServerCommand {
            program: String::new(),
            arguments: Vec::new(),
        },
        extra_arguments: Vec::new(),
        ready_markers: MARKERS,
        open_progress: OpenProgress::HoldsReady,
        environment: Vec::new(),
        jdk: "25".to_owned(),
    };
    runtime().block_on(async {
        let (ours, theirs) = duplex(1 << 16);
        tokio::spawn(serve(theirs, pulls, opens));
        let mut session = session_over(ours, project.path());
        session.initialize().await;
        converse(session, &server, "demo", "c1", project.path(), probes).await
    })
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("a runtime")
}

fn session_over(stream: DuplexStream, project: &Path) -> Session {
    let (reader, writer) = split(stream);
    Session::over(
        Box::new(reader),
        Box::new(writer),
        Url::from_directory_path(project).expect("an absolute directory"),
        Duration::from_secs(10),
        Clock::start(),
    )
}

fn latency_of(recording: &Recording, id: &str) -> f64 {
    recording
        .answers
        .iter()
        .find(|answer| answer.probe.id == id)
        .and_then(|answer| answer.latency_ms)
        .unwrap_or_else(|| panic!("{id} has a time"))
}

#[track_caller]
fn assert_within(millis: f64, at_least: u64, below: f64) {
    assert!(
        millis >= at_least as f64 && millis < below,
        "{millis} ms is not from {at_least} ms up to {below} ms"
    );
}

#[test]
fn pushed_diagnostics_are_timed_from_the_text_to_the_push_without_the_quiet_wait() {
    let recording = recorded(
        false,
        &[
            question("as it is", Method::Diagnostics, false),
            question("edited", Method::Diagnostics, true),
            question("later", Method::Diagnostics, false),
        ],
    );
    for id in ["as it is", "edited"] {
        assert_within(latency_of(&recording, id), READS + PUSHES_AFTER, PUSH_QUIET);
    }
    // Other questions came between the text and this one: no honest time.
    assert_eq!(recording.answers[2].latency_ms, None);
}

#[test]
fn pulled_diagnostics_are_timed_from_the_same_moment() {
    let recording = recorded(
        true,
        &[
            question("as it is", Method::Diagnostics, false),
            question("edited", Method::Diagnostics, true),
            question("later", Method::Diagnostics, false),
        ],
    );
    for id in ["as it is", "edited"] {
        assert_within(latency_of(&recording, id), READS + ANSWERS, PUSH_QUIET);
    }
    assert_eq!(recording.answers[2].latency_ms, None);
}

#[test]
fn only_the_question_is_in_its_time_and_the_rest_is_shown_apart() {
    let recording = recorded(
        true,
        &[
            question("hover", Method::Hover, false),
            question("completion", Method::Completion, true),
            question("calls", Method::CallHierarchy, false),
        ],
    );
    // The start holds the talking after the ready message and not the
    // quiet; the ready message and the index are apart.
    let startup = recording.startup.expect("a startup");
    let (settled, ready) = (
        startup.settled_ms.expect("a time"),
        startup.ready_ms.expect("a time"),
    );
    let talked = READY_AFTER + TALKS;
    assert_within(settled, talked, (talked + QUIET) as f64);
    assert_within(ready, READY_AFTER, settled - (TALKS / 2) as f64);
    assert_within(startup.index_ms.expect("a time"), INDEX, QUIET as f64);
    assert!(recording.import_seconds * 1000.0 >= (talked + QUIET + INDEX) as f64);

    // The change is in the time of the completion, the resolves are not.
    let resolves = recording.answers[1].resolve_ms.clone().expect("times");
    assert_eq!(resolves.len(), 3);
    for resolve in &resolves {
        assert_within(*resolve, RESOLVES, 2.0 * RESOLVES as f64 + 1000.0);
    }
    assert_within(
        latency_of(&recording, "completion"),
        READS + ANSWERS,
        resolves.iter().sum(),
    );
    assert_eq!(recording.answers[0].resolve_ms, None);

    // The three requests of a hierarchy are one time.
    assert_within(latency_of(&recording, "calls"), 3 * ANSWERS, PUSH_QUIET);

    // The document messages are waited for and timed, and the hover after
    // the `didOpen` does not hold the time of it.
    let times: Vec<(Message, &str)> = recording
        .documents
        .iter()
        .map(|sent| (sent.message, sent.of.as_str()))
        .collect();
    assert_eq!(
        times,
        [
            (Message::Opened, FILE),
            (Message::TakenBack, "completion"),
            (Message::Closed, FILE)
        ]
    );
    for sent in &recording.documents[..2] {
        assert_within(sent.millis.expect("a time"), READS, PUSH_QUIET);
    }
    assert!(recording.documents[2].millis.is_some());
    assert_within(latency_of(&recording, "hover"), ANSWERS, PUSH_QUIET);
}

/// How long a `didOpen` keeps the server busy where it must be seen.
const OPENS: u64 = 1500;

#[test]
fn the_work_after_an_open_is_in_the_definition_asked_at_once_and_in_no_other() {
    let recording = recorded_with(
        false,
        OPENS,
        &[
            question("hover", Method::Hover, false),
            question("definition", Method::Definition, false),
        ],
    );
    assert_within(latency_of(&recording, "definition"), ANSWERS, OPENS as f64);
    let opened = recording.open_then_definition.as_ref().expect("asked");
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].probe.id, "definition");
    assert_eq!(opened[0].answer, recording.answers[1].answer);
    // One open is in it, and not the close or the quiet before it.
    let time = opened[0].latency_ms.expect("a time");
    assert_within(time, OPENS + ANSWERS, 2.0 * OPENS as f64);
    // The extra open is in no other time and no other answer.
    assert_eq!(recording.answers.len(), 2);
    assert_eq!(recording.documents.len(), 2);
    assert!(
        recording.is_reusable(
            "c1",
            "25",
            &recording
                .answers
                .iter()
                .map(|answer| answer.probe.clone())
                .collect::<Vec<_>>()
        )
    );
}

#[test]
fn a_few_definitions_of_each_file_are_asked_after_an_open() {
    let mut probes: Vec<Probe> = (0..9)
        .map(|index| question(&format!("a{index}"), Method::Definition, false))
        .collect();
    probes.push(question("edited", Method::Definition, true));
    probes.push(question("hover", Method::Hover, false));
    let mut other = question("b", Method::Definition, false);
    other.file = "B.java".to_owned();
    probes.push(other);
    let ids: Vec<&str> = asked_after_open(&probes)
        .into_iter()
        .map(|probe| probe.id.as_str())
        .collect();
    assert_eq!(ids, ["a0", "a3", "a6", "b"]);
}

#[test]
fn a_server_that_goes_on_talking_is_not_quiet() {
    let project = tempfile::tempdir().expect("a temporary directory");
    runtime().block_on(async {
        let (ours, theirs) = duplex(1 << 16);
        let mut session = session_over(ours, project.path());
        let (_hears, says) = split(theirs);
        let says = Output::new(says.into());
        let output = says.clone();
        let talks = tokio::spawn(async move {
            loop {
                say(&output, json!({"method": "$/progress", "params": {}})).await;
                sleep(Duration::from_millis(20)).await;
            }
        });
        let quiet = Duration::from_millis(500);
        let within = |millis| Instant::now() + Duration::from_millis(millis);
        assert!(!session.is_quiet(quiet, within(1200)).await);
        talks.abort();
        assert!(session.is_quiet(quiet, within(60_000)).await);
        // One that is gone is not quiet.
        says.lock().await.shutdown().await.expect("the pipe closes");
        assert!(!session.is_quiet(quiet, within(60_000)).await);
    });
}

#[test]
fn a_server_that_answers_nothing_has_no_time_and_is_pinged_once() {
    let project = tempfile::tempdir().expect("a temporary directory");
    runtime().block_on(async {
        let (ours, theirs) = duplex(1 << 16);
        let mut session = session_over(ours, project.path());
        // It hears everything and says nothing more.
        let (_hears, mut says) = split(theirs);
        says.shutdown().await.expect("the pipe closes");
        session.open_document(FILE, "class A {}\n").await;
        let mut pings = true;
        assert_eq!(until_it_answers(&mut session, &mut pings).await, None);
        assert!(!pings);
        assert_eq!(until_it_answers(&mut session, &mut pings).await, None);
        // No push arrived, and no request was answered.
        let diagnostics = question("d", Method::Diagnostics, true);
        assert_eq!(latency(&mut session, &diagnostics, true), None);
        ask(&mut session, &question("h", Method::Hover, false), "").await;
        let hover = question("h", Method::Hover, false);
        assert_eq!(latency(&mut session, &hover, false), None);
    });
}

#[test]
fn a_push_from_before_the_edit_has_no_time_rather_than_zero() {
    let project = tempfile::tempdir().expect("a temporary directory");
    runtime().block_on(async {
        let (ours, _theirs) = duplex(1 << 16);
        let mut session = session_over(ours, project.path());
        let before = Instant::now();
        session.change_document(FILE, 2, "class A {}\n").await;
        let uri = session.uri(FILE).to_string();
        session.clock.pushed.insert(uri, before);
        assert!(session.diagnostics_arrived(FILE).is_some());
        let edited = question("d", Method::Diagnostics, true);
        assert_eq!(latency(&mut session, &edited, false), None);
    });
}

#[test]
fn a_quiet_the_deadline_cut_short_is_no_startup() {
    let project = tempfile::tempdir().expect("a temporary directory");
    runtime().block_on(async {
        let (ours, theirs) = duplex(1 << 16);
        tokio::spawn(serve(theirs, true, READS));
        let mut session = session_over(ours, project.path());
        session.initialize().await;
        let markers = [("ServiceReady", Duration::from_secs(3600))];
        let deadline = Instant::now() + Duration::from_millis(READY_AFTER + 1000);
        assert!(
            session
                .wait_until_ready("fake", &markers, OpenProgress::HoldsReady, deadline)
                .await
        );
        assert!(session.clock.ready.is_none());
        assert!(session.clock.settled.is_none());
    });
}

/// The clock of a wait for a server that begins a progress, says it is
/// ready, says nothing for [`SYNCS`] and, when `ends`, ends the progress;
/// and what the wait answered.
fn waited(open_progress: OpenProgress, ends: bool, deadline: u64) -> (bool, Clock) {
    let project = tempfile::tempdir().expect("a temporary directory");
    runtime().block_on(async {
        let (ours, theirs) = duplex(1 << 16);
        let mut session = session_over(ours, project.path());
        // Held to the end: a closed pipe is a server that went away.
        let (_hears, says) = split(theirs);
        let says = Output::new(says.into());
        let output = says.clone();
        tokio::spawn(async move {
            let progress = |token: &str, value: Value| {
                json!({"method": "$/progress", "params": {"token": token, "value": value}})
            };
            let ready = json!({"method": "window/logMessage",
                               "params": {"message": "library indexing done"}});
            // A report on a token that never began holds nothing back.
            say(&output, progress("other", json!({"kind": "report"}))).await;
            say(&output, progress("sync", json!({"kind": "begin"}))).await;
            say(&output, ready).await;
            sleep(Duration::from_millis(SYNCS)).await;
            if ends {
                let end = json!({"kind": "end", "message": "Ready"});
                say(&output, progress("sync", end)).await;
            }
        });
        let markers = [("library indexing done", Duration::from_millis(SYNC_QUIET))];
        let deadline = Instant::now() + Duration::from_millis(deadline);
        let ready = session
            .wait_until_ready("fake", &markers, open_progress, deadline)
            .await;
        drop(says);
        (ready, session.clock)
    })
}

/// How long the progress stays open, and the shorter quiet of the marker.
const SYNCS: u64 = 1500;
const SYNC_QUIET: u64 = 300;

fn since_start(clock: &Clock, at: Option<Instant>) -> f64 {
    millis_between(clock.started, at.expect("a time")).expect("a time after the start")
}

#[test]
fn a_server_with_an_open_progress_is_done_when_the_progress_ends() {
    let (ready, clock) = waited(OpenProgress::HoldsReady, true, 60_000);
    assert!(ready);
    let settled = since_start(&clock, clock.settled);
    assert_within(settled, SYNCS, 30_000.0);
    assert!(since_start(&clock, clock.ready) < settled - (SYNCS / 2) as f64);
    // The quiet after the end was waited for.
    let waited = clock.started.elapsed().as_secs_f64() * 1000.0;
    assert!(waited >= settled + SYNC_QUIET as f64);
}

#[test]
fn a_progress_that_never_ends_is_not_ready_at_the_deadline() {
    let (ready, clock) = waited(OpenProgress::HoldsReady, false, 1000);
    assert!(!ready);
    assert!(clock.ready.is_none() && clock.settled.is_none());
}

/// As jdtls and the Kotlin LSP are waited for, by the benchmark and by the
/// recorder of the cases: the quiet alone decides.
#[test]
fn an_open_progress_is_ignored_where_it_says_nothing() {
    let (ready, clock) = waited(OpenProgress::Ignored, false, 60_000);
    assert!(ready);
    assert_eq!(clock.settled, clock.ready);
    assert!(clock.ready.is_some());
    assert!(clock.started.elapsed() < Duration::from_secs(30));
}

/// What a wait for the Kotlin LSP answers when the server says that its
/// import is done while it still indexes, then nothing, and then, when
/// `indexes`, that it is ready. The clock is the wait's.
fn kotlin_lsp_waited(indexes: bool, deadline: u64) -> (bool, Clock) {
    let project = tempfile::tempdir().expect("a temporary directory");
    runtime().block_on(async {
        let (ours, theirs) = duplex(1 << 16);
        let mut session = session_over(ours, project.path());
        let (_hears, says) = split(theirs);
        let says = Output::new(says.into());
        let output = says.clone();
        tokio::spawn(async move {
            let indexing = json!({"token": "index", "value": {"kind": "begin"}});
            say(&output, json!({"method": "$/progress", "params": indexing})).await;
            let imported = json!({"method": "intellij/workspaceImportState",
                                  "params": {"phase": "FINISHED"}});
            say(&output, imported).await;
            if indexes {
                sleep(Duration::from_millis(SYNCS)).await;
                say(
                    &output,
                    json!({"method": "intellij/ready-for-test", "params": {}}),
                )
                .await;
            }
        });
        let deadline = Instant::now() + Duration::from_millis(deadline);
        let ready = session
            .wait_until_ready("fake", KOTLIN_LSP_READY, REFERENCE_PROGRESS, deadline)
            .await;
        drop(says);
        (ready, session.clock)
    })
}

#[test]
fn the_kotlin_lsp_is_not_ready_when_only_its_import_is_done() {
    let (ready, clock) = kotlin_lsp_waited(false, 1000);
    assert!(!ready);
    assert!(clock.ready.is_none());
}

#[test]
fn the_kotlin_lsp_is_ready_when_it_says_that_it_indexed() {
    let (ready, clock) = kotlin_lsp_waited(true, 60_000);
    assert!(ready);
    assert!(since_start(&clock, clock.ready) >= SYNCS as f64);
}

/// A recording made before the times were measured this way: its `millis`
/// held the quiet wait and the resolves.
#[test]
fn a_recording_without_times_is_read_but_not_reused() {
    let probe = question("one", Method::Hover, false);
    let old = json!({
        "server": "jdtls", "repo": "demo", "commit": "c1", "jdk": "25", "ready": true,
        "import_seconds": 16.3, "answer_seconds": 103.8,
        "answers": [{"probe": probe, "answer": "null", "millis": 0}],
    });
    let mut old: Recording = serde_json::from_value(old).expect("an old recording is read");
    let probes = [probe];
    assert_eq!(old.answers[0].latency_ms, None);
    assert!(!old.is_reusable("c1", "25", &probes));

    // One that only knows when the server said it was ready.
    let startup = json!({"ready_ms": 2864.0, "index_ms": 80.0});
    let mut startup: Startup = serde_json::from_value(startup).expect("an old startup is read");
    assert_eq!(startup.settled_ms, None);
    old.startup = Some(startup);
    assert!(!old.is_reusable("c1", "25", &probes));

    startup.settled_ms = Some(8100.0);
    old.startup = Some(startup);
    // From before a definition was asked at once after an open.
    assert!(old.open_then_definition.is_none());
    assert!(!old.is_reusable("c1", "25", &probes));

    old.open_then_definition = Some(Vec::new());
    assert!(old.is_reusable("c1", "25", &probes));
    assert!(!old.is_reusable("c2", "25", &probes));
    assert!(!old.is_reusable("c1", "21", &probes));
    assert!(!old.is_reusable("c1", "25", &[]));
    let other = [question("two", Method::Hover, false)];
    assert!(!old.is_reusable("c1", "25", &other));
}
