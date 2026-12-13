//! The server a case is asked of, and the LSP conversation with it.
//!
//! The server is this crate's own, run inside the test process and reached
//! through an in-memory pipe: no executable is spawned, and the sources
//! arrive as `didOpen` text. Only a fixture with a file the editor does not
//! open (a build file, a source marked `(not open)`) is written to disk, in
//! a directory of its own that the server is told is the workspace.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};
use tower_lsp::Server;
use tower_lsp::lsp_types::Url;

use super::fixture::{Fixture, FixtureFile};
use crate::indexer::Indexer;
use crate::indexer::library::Libraries;

/// The project's name. jdtls names a Maven project by its `artifactId`, and
/// the recorded answers ([`super::compat`]) were made in a project whose
/// build file says this, so the workspace directory javak-lsp names its
/// project after must say the same: a hover's `Source: *[<project>](…)*` and
/// a diagnostic's "project <project>" then compare equal without a strip.
pub(super) const PROJECT_NAME: &str = "compat";
/// Where the server is told its workspace is. Nothing is there.
const MEMORY_ROOT: &str = "/compat";
const PIPE_CAPACITY: usize = 1 << 20;
const POLL_INTERVAL: Duration = Duration::from_millis(50);
/// How long a case waits for an answer before it takes "nothing" for one.
const PATIENCE: Duration = Duration::from_secs(5);
/// The same, for a server in another process: a JVM answers its first
/// requests while it is still warming up.
const CHILD_PATIENCE: Duration = Duration::from_secs(30);
/// How often a server's import says it is still going.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// How long pushed diagnostics must stay unchanged to be the answer.
const QUIET: Duration = Duration::from_secs(3);
/// `FileChangeType` of `workspace/didChangeWatchedFiles`.
const CREATED: u8 = 1;
const DELETED: u8 = 3;

type Reader = Box<dyn AsyncRead + Send + Unpin>;
type Writer = Box<dyn AsyncWrite + Send + Unpin>;

/// The task serving a session, aborted with it.
struct Host(tokio::task::JoinHandle<()>);

impl Drop for Host {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// What a case makes of a request the server answers with an error.
#[derive(Clone, Copy)]
pub(super) enum OnError {
    /// The request is one the server must answer: the case fails.
    Panic,
    /// The error is the server's way of answering "nothing here".
    AnswerNothing,
    /// As [`OnError::AnswerNothing`], except an internal error (`-32603`):
    /// the server failed, which is answered as [`failure`] says.
    AnswerNothingUnlessItFailed,
}

/// The key of the answer [`OnError::AnswerNothingUnlessItFailed`] gives for
/// a request the server failed: `{"failed": "<what it said>"}`.
pub(super) const FAILED: &str = "failed";

/// What the server said when it failed to answer, where it did.
pub(super) fn failure(answer: &Value) -> Option<&str> {
    answer.get(FAILED).and_then(Value::as_str)
}

/// An initialized server with every file of a fixture open.
pub(super) struct Session {
    writer: Writer,
    incoming: mpsc::UnboundedReceiver<Value>,
    next_id: u64,
    /// The URIs the server has published diagnostics for.
    diagnosed: HashSet<String>,
    /// The latest diagnostics each URI was published with, for a server
    /// that pushes them rather than answering `textDocument/diagnostic`.
    published: HashMap<String, Value>,
    /// Where the fixture's files live, as the server sees them.
    root: Url,
    /// What `initialize` is told the workspace is: the same as [`Self::root`]
    /// in memory, the project above it on disk.
    project: Url,
    /// Where [`Self::load`] writes the fixture, when the server reads files
    /// from a disk rather than from `didOpen` text.
    disk: Option<PathBuf>,
    /// How long one request may take. A JVM needs longer than a thread.
    patience: Duration,
    /// What the server said it can do in its `initialize` answer.
    capabilities: Value,
    /// The JDK the server was started with, when it is not `JAVA_HOME`'s.
    java_home: Option<PathBuf>,
    _host: Option<Host>,
    _child: Option<tokio::process::Child>,
    /// The directory an in-memory server reads unopened files from, removed
    /// with the session.
    _scratch: Option<tempfile::TempDir>,
}

impl Session {
    pub(super) async fn open(fixture: &Fixture) -> Self {
        // A file the editor does not open is one the server reads from
        // disk: the whole fixture goes there, as a project would be.
        // The workspace directory is named like the in-memory root, inside a
        // temporary parent, so the project name a hover shows is the same on
        // every run.
        // A case that declares a source level has a project of that level
        // on disk before the server starts, as jdtls's is ([`super::compat`]):
        // the level is read when the project is imported.
        let scratch = (fixture.source_level.is_some()
            || fixture.files.iter().any(|file| !file.is_opened()))
        .then(|| {
            let parent = tempfile::tempdir().expect("a temporary directory");
            let directory = parent.path().join(MEMORY_ROOT.trim_start_matches('/'));
            std::fs::create_dir(&directory).expect("a workspace directory");
            for file in &fixture.files {
                write_file(&directory, file);
            }
            // The project jdtls is recorded in has a build file at its root
            // ([`super::compat`]'s `write_project_marks`): a Java case that
            // brings none gets the same one, so a file outside every build
            // is outside it for both servers.
            let brings_build_file = fixture.files.iter().any(|file| file.path == "pom.xml");
            let only_java = fixture.files.iter().all(|file| !file.path.ends_with(".kt"));
            if let Some(level) = &fixture.source_level {
                std::fs::write(directory.join("pom.xml"), super::fixture::java_pom(level))
                    .expect("the build file is writable");
            } else if only_java && !brings_build_file {
                std::fs::write(
                    directory.join("pom.xml"),
                    super::fixture::java_pom(super::fixture::DEFAULT_SOURCE_LEVEL),
                )
                .expect("the build file is writable");
            }
            (parent, directory)
        });
        let workspace = scratch.as_ref().map_or_else(
            || PathBuf::from(MEMORY_ROOT),
            |(_, directory)| directory.clone(),
        );
        let scratch = scratch.map(|(parent, _)| parent);
        let (reader, writer, root, host) = in_memory(
            workspace,
            &fixture.jdk,
            fixture.files.iter().any(|file| file.path.ends_with(".kt")),
        );
        let mut session = Self {
            writer,
            incoming: frames(reader),
            next_id: 0,
            diagnosed: HashSet::new(),
            published: HashMap::new(),
            project: root.clone(),
            root,
            disk: None,
            patience: PATIENCE,
            capabilities: Value::Null,
            java_home: None,
            _host: Some(host),
            _child: None,
            _scratch: scratch,
        };
        session.initialize().await;
        session.load(fixture).await;
        session
    }

    /// Another server, run as `program args…`, reading the fixture from
    /// `source_root` inside the project at `project_root`.
    ///
    /// The process outlives one case: its JVM, its JDK scan and its index
    /// cost more than every case put together, so one session is loaded
    /// and unloaded ([`Self::load`]) once per case instead.
    pub(super) async fn spawn(
        program: &str,
        arguments: &[String],
        project_root: &Path,
        source_root: &Path,
    ) -> Self {
        let mut child = tokio::process::Command::new(program)
            .args(arguments)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .unwrap_or_else(|error| panic!("{program} starts: {error}"));
        let reader = child.stdout.take().expect("a piped stdout");
        let writer = child.stdin.take().expect("a piped stdin");
        let mut session = Self {
            writer: Box::new(writer),
            incoming: frames(Box::new(reader)),
            next_id: 0,
            diagnosed: HashSet::new(),
            published: HashMap::new(),
            root: directory_url(source_root),
            project: directory_url(project_root),
            disk: Some(source_root.to_owned()),
            patience: CHILD_PATIENCE,
            capabilities: Value::Null,
            java_home: None,
            _host: None,
            _child: Some(child),
            _scratch: None,
        };
        session.initialize().await;
        session
    }

    /// Another server, run as `program args…` inside a real project at
    /// `project_root`: the project's files are already on disk, every path
    /// is read from the project down, and nothing is written. Documents are
    /// opened one at a time ([`Self::open_document`]).
    pub(super) async fn spawn_in_project(
        program: &str,
        arguments: &[String],
        project_root: &Path,
        stderr: std::process::Stdio,
        patience: Duration,
        environment: &[(String, String)],
    ) -> Self {
        let mut child = tokio::process::Command::new(program)
            .args(arguments)
            .envs(environment.iter().map(|(name, value)| (name, value)))
            .current_dir(project_root)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(stderr)
            .kill_on_drop(true)
            .spawn()
            .unwrap_or_else(|error| panic!("{program} starts: {error}"));
        let reader = child.stdout.take().expect("a piped stdout");
        let writer = child.stdin.take().expect("a piped stdin");
        let root = directory_url(project_root);
        let mut session = Self {
            writer: Box::new(writer),
            incoming: frames(Box::new(reader)),
            next_id: 0,
            diagnosed: HashSet::new(),
            published: HashMap::new(),
            project: root.clone(),
            root,
            disk: None,
            patience,
            capabilities: Value::Null,
            java_home: environment
                .iter()
                .find(|(name, _)| name == "JAVA_HOME")
                .map(|(_, home)| PathBuf::from(home)),
            _host: None,
            _child: Some(child),
            _scratch: None,
        };
        session.initialize().await;
        session
    }

    /// Waits until the server says it has read the project, then until it
    /// has been quiet for a moment. A message (`language/status`, a log or a
    /// shown message) containing one of `markers`' texts is the signal; each
    /// marker names how long the quiet after it must last. `false` when
    /// `deadline` passes first, or the server goes away.
    ///
    /// What the server says meanwhile is printed as `[label] …`, and a line
    /// every [`HEARTBEAT`] says how long it has been, so a long import is
    /// seen to be moving.
    pub(super) async fn wait_until_ready(
        &mut self,
        label: &str,
        markers: &[(&str, Duration)],
        deadline: Instant,
    ) -> bool {
        let started = Instant::now();
        let mut heartbeat = started + HEARTBEAT;
        let mut quiet: Option<(Duration, Instant)> = None;
        let mut last_said = String::new();
        loop {
            let now = Instant::now();
            if let Some((_, until)) = quiet
                && now >= until
            {
                return true;
            }
            if now >= deadline {
                eprintln!(
                    "    [{label}] not ready after {}s",
                    started.elapsed().as_secs()
                );
                return quiet.is_some();
            }
            if now >= heartbeat {
                eprintln!(
                    "    [{label}] still importing… {}s",
                    started.elapsed().as_secs()
                );
                heartbeat = now + HEARTBEAT;
            }
            let wait = quiet
                .map_or(deadline, |(_, until)| until.min(deadline))
                .min(heartbeat);
            let message = match timeout_at(wait, self.incoming.recv()).await {
                Err(_) => continue,
                Ok(None) => {
                    eprintln!("    [{label}] the server went away");
                    return false;
                }
                Ok(Some(message)) => message,
            };
            let said = what_it_says(&message);
            if !said.is_empty() && said != last_said {
                eprintln!("    [{label}] {said}");
                last_said = said.clone();
            }
            // Servers announce readiness in their own words: a status type
            // or a message (jdtls, javak-lsp), or a notification of their
            // own whose method and phase say it (the Kotlin LSP's
            // `intellij/ready-for-test`, `intellij/workspaceImportState`).
            let text = [
                message["method"].as_str(),
                message["params"]["type"].as_str(),
                message["params"]["message"].as_str(),
                message["params"]["phase"].as_str(),
            ]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
            if let Some((_, after)) = markers.iter().find(|(marker, _)| text.contains(marker)) {
                // The latest marker says how long to wait: a server that
                // says it has more to do ("decompiling…") is waited for.
                quiet = Some((*after, Instant::now() + *after));
            } else if let Some((after, _)) = quiet {
                // Still talking: the quiet starts again.
                quiet = Some((after, Instant::now() + after));
            }
            self.answer_server(&message).await;
        }
    }

    /// Opens the file at `path` (below the root) with `text`. Diagnostics
    /// published for it before are forgotten, so the next ones are fresh.
    pub(super) async fn open_document(&mut self, path: &str, text: &str) {
        self.published.remove(&self.key(path));
        self.did_open(path, text).await;
    }

    /// Replaces the open file's text, as an editor with full sync does.
    pub(super) async fn change_document(&mut self, path: &str, version: i32, text: &str) {
        let uri = self.uri(path);
        self.published.remove(&self.key(path));
        let params = json!({
            "textDocument": {"uri": uri, "version": version},
            "contentChanges": [{"text": text}],
        });
        self.notify("textDocument/didChange", params).await;
    }

    pub(super) async fn close_document(&mut self, path: &str) {
        let document = json!({"uri": self.uri(path)});
        self.notify("textDocument/didClose", json!({"textDocument": document}))
            .await;
        self.published.remove(&self.key(path));
    }

    /// Asks the server to stop, without waiting long for it.
    pub(super) async fn shutdown(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        self.request("shutdown", Value::Null, OnError::AnswerNothing, deadline)
            .await;
        self.notify("exit", Value::Null).await;
    }

    /// Puts the fixture in front of the server and waits until it has read
    /// it: on disk where there is one, and the files an editor would have
    /// open opened.
    pub(super) async fn load(&mut self, fixture: &Fixture) {
        let files = self.served(fixture);
        if let Some(disk) = self.disk.clone() {
            for file in &files {
                write_file(&disk, file);
            }
            self.watched(&files, CREATED).await;
        }
        let opened: Vec<&FixtureFile> = files.into_iter().filter(|file| file.is_opened()).collect();
        for file in &opened {
            self.did_open(&file.path, &file.text).await;
        }
        self.wait_until_read(&opened).await;
    }

    /// Takes the fixture away again, so the next case's `com.demo.Main` is
    /// the only one the server knows.
    pub(super) async fn unload(&mut self, fixture: &Fixture) {
        let files = self.served(fixture);
        for file in files.iter().filter(|file| file.is_opened()) {
            let document = json!({"uri": self.uri(&file.path)});
            self.notify("textDocument/didClose", json!({"textDocument": document}))
                .await;
        }
        if let Some(disk) = self.disk.clone() {
            let mut emptied = Vec::new();
            for file in &files {
                let path = disk.join(&file.path);
                let _ = std::fs::remove_file(&path);
                // An emptied directory is still a package to jdtls: the next
                // case would be offered `foo` because an earlier one had
                // `/foo/A.java`. It goes, and jdtls is told it went.
                let mut directory = path.parent();
                while let Some(empty) = directory.filter(|directory| *directory != disk) {
                    if std::fs::remove_dir(empty).is_err() {
                        break;
                    }
                    emptied.push(Url::from_file_path(empty).expect("an absolute directory"));
                    directory = empty.parent();
                }
            }
            self.watched(&files, DELETED).await;
            if !emptied.is_empty() {
                let changes: Vec<Value> = emptied
                    .iter()
                    .map(|uri| json!({"uri": uri, "type": DELETED}))
                    .collect();
                self.notify(
                    "workspace/didChangeWatchedFiles",
                    json!({"changes": changes}),
                )
                .await;
            }
        }
        self.diagnosed.clear();
        self.published.clear();
    }

    /// Whether the server answers `textDocument/diagnostic` (pull), as it
    /// said in its `initialize` answer; otherwise it only pushes them.
    pub(super) fn pulls_diagnostics(&self) -> bool {
        !self.capabilities["diagnosticProvider"].is_null()
    }

    /// Whether the server runs in another process: one that is not this
    /// crate's, so it may only push diagnostics (jdtls does).
    pub(super) fn is_child(&self) -> bool {
        self._child.is_some()
    }

    /// The diagnostics last pushed for `path`, waited for the way
    /// [`Self::request_until`] waits for an answer: until `settled` accepts
    /// them and nothing new has arrived for a moment, or patience runs out.
    /// A server builds before it reports, and reports again as it learns
    /// more, so the last word is the one that counts.
    pub(super) async fn pushed_diagnostics(
        &mut self,
        path: &str,
        settled: impl Fn(&Value) -> bool,
    ) -> Value {
        let uri = self.key(path);
        let deadline = Instant::now() + self.patience;
        let mut quiet_until = Instant::now() + QUIET;
        loop {
            let current = self.published.get(&uri).cloned().unwrap_or(Value::Null);
            let now = Instant::now();
            if now >= deadline || (settled(&current) && now >= quiet_until) {
                return current;
            }
            let wait = if settled(&current) {
                quiet_until
            } else {
                deadline
            };
            match self.receive(wait).await {
                Some(message) => {
                    if message["method"] == "textDocument/publishDiagnostics" {
                        quiet_until = Instant::now() + QUIET;
                    }
                    self.answer_server(&message).await;
                }
                None if Instant::now() >= deadline => return current,
                None => {}
            }
        }
    }

    /// The fixture's files this server is handed. A case gives this crate's
    /// server, which runs without a JDK, the JDK classes it uses as files
    /// of their own (`/java/lang/Deprecated.java`); a server with a real
    /// JDK refuses a second `java.lang`, so it is given its own instead.
    fn served<'a>(&self, fixture: &'a Fixture) -> Vec<&'a FixtureFile> {
        fixture
            .files
            .iter()
            .filter(|file| {
                self.disk.is_none()
                    || !(file.path.starts_with("java/") || file.path.starts_with("javax/"))
            })
            .collect()
    }

    /// Tells the server the fixture's files appeared or went away, the way
    /// an editor would: a server that reads a disk indexes what it is told
    /// about, not what it is handed.
    async fn watched(&mut self, files: &[&FixtureFile], change: u8) {
        let changes: Vec<Value> = files
            .iter()
            .map(|file| json!({"uri": self.uri(&file.path), "type": change}))
            .collect();
        self.notify(
            "workspace/didChangeWatchedFiles",
            json!({"changes": changes}),
        )
        .await;
    }

    /// Reads the fixture's paths from `directory` from now on: a case that
    /// spells its source root itself (`/src/main/java/…`) is placed at the
    /// project, every other one under the source root.
    pub(super) fn place_at(&mut self, directory: &Path) {
        self.root = directory_url(directory);
        if self.disk.is_some() {
            self.disk = Some(directory.to_owned());
        }
    }

    /// The key diagnostics for `path` are kept under: its URI with symlinks
    /// resolved, as a JVM publishes it (see [`resolved`]).
    fn key(&self, path: &str) -> String {
        resolved(self.uri(path).as_str())
    }

    pub(super) fn uri(&self, path: &str) -> Url {
        self.root.join(path).expect("a fixture path is relative")
    }

    /// `answer` with the temporary workspace spelled the same on every run
    /// and by every server, so javak's answer and jdtls's compare equal:
    /// the fixture's root as `file:///` (its path as `/`), and a project
    /// above it on disk as `file:///<project>/`. Each is masked as given and
    /// with its symlinks resolved — macOS's `/var/folders/…` is
    /// `/private/var/folders/…`, and a JVM answers with either. A place in
    /// the JDK or a library is named as [`library_place`] names it
    /// ([`libraries_named`]); everything else is left as the server sent it.
    pub(super) fn masked(&self, answer: &Value) -> Value {
        let mut directories = vec![(&self.root, "/")];
        if self.project != self.root {
            directories.push((&self.project, "/<project>/"));
        }
        let mut prefixes = Vec::new();
        for (url, masked) in directories {
            let Ok(path) = url.to_file_path() else {
                prefixes.push((url.to_string(), format!("file://{masked}")));
                continue;
            };
            let resolved = std::fs::canonicalize(&path).ok();
            for path in std::iter::once(path).chain(resolved) {
                if let Ok(url) = Url::from_directory_path(&path) {
                    prefixes.push((url.to_string(), format!("file://{masked}")));
                }
                let path = format!("{}/", path.display().to_string().trim_end_matches('/'));
                prefixes.push((path, masked.to_owned()));
            }
        }
        // Longest first: `/var/folders/x/` is inside `/private/var/folders/x/`,
        // and the project's prefix inside its source root's.
        prefixes.sort_by_key(|(from, _)| std::cmp::Reverse(from.len()));
        prefixes.dedup();
        mask(answer, &prefixes)
    }

    /// The `result` of `method`, asked again until `settled` accepts it or
    /// patience runs out: a server answers `null` or a partial list while it
    /// is still reading what was just opened, and a client asks again.
    pub(super) async fn request_until(
        &mut self,
        method: &str,
        params: Value,
        on_error: OnError,
        settled: impl Fn(&Value) -> bool,
    ) -> Value {
        let deadline = Instant::now() + self.patience;
        loop {
            let result = self
                .request(method, params.clone(), on_error, deadline)
                .await;
            if settled(&result) || Instant::now() >= deadline {
                return result;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    /// Opening a file only hands it over; the server reads it afterwards,
    /// and reports the file's diagnostics once it has. Waits for those, for
    /// every file, or until patience runs out.
    async fn wait_until_read(&mut self, files: &[&FixtureFile]) {
        let deadline = Instant::now() + self.patience;
        let all_read = |session: &Self| {
            files
                .iter()
                .all(|file| session.diagnosed.contains(&session.key(&file.path)))
        };
        while !all_read(self) {
            let Some(message) = self.receive(deadline).await else {
                return;
            };
            self.answer_server(&message).await;
        }
    }

    /// `method`'s answer, waited for until `deadline` rather than for the
    /// session's patience; nothing where the server answers an error.
    pub(super) async fn request_by(
        &mut self,
        method: &str,
        params: Value,
        deadline: Instant,
    ) -> Value {
        self.request(method, params, OnError::AnswerNothing, deadline)
            .await
    }

    async fn request(
        &mut self,
        method: &str,
        params: Value,
        on_error: OnError,
        deadline: Instant,
    ) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
            .await;
        loop {
            let message = self.receive(deadline).await;
            let Some(message) = message else {
                return Value::Null;
            };
            if message.get("method").is_some() {
                self.answer_server(&message).await;
            } else if message["id"] == json!(id) {
                if let Some(error) = message.get("error") {
                    match on_error {
                        OnError::Panic => panic!("{method} failed: {error}"),
                        OnError::AnswerNothing => return Value::Null,
                        OnError::AnswerNothingUnlessItFailed => {
                            if error["code"] != json!(-32603) {
                                return Value::Null;
                            }
                            // The message says little ("Internal error");
                            // the first line of the data names the exception.
                            let data = error["data"].as_str().unwrap_or_default();
                            let cause =
                                data.lines().next().unwrap_or_default().trim_start_matches(
                                    "java.util.concurrent.CompletionException: ",
                                );
                            let said = if cause.is_empty() {
                                error["message"].as_str().unwrap_or("internal error")
                            } else {
                                cause
                            };
                            return json!({ FAILED: said });
                        }
                    }
                }
                return message.get("result").cloned().unwrap_or(Value::Null);
            }
        }
    }

    async fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}))
            .await;
    }

    async fn send(&mut self, message: Value) {
        let body = message.to_string();
        let frame = format!("Content-Length: {}\r\n\r\n{body}", body.len());
        self.writer
            .write_all(frame.as_bytes())
            .await
            .expect("the server reads what it is sent");
        self.writer.flush().await.expect("the pipe flushes");
    }

    /// The next message, or `None` once `deadline` passes or the server is gone.
    async fn receive(&mut self, deadline: Instant) -> Option<Value> {
        let message = timeout_at(deadline, self.incoming.recv())
            .await
            .ok()
            .flatten()?;
        if message["method"] == "textDocument/publishDiagnostics"
            && let Some(uri) = message["params"]["uri"].as_str()
        {
            let uri = resolved(uri);
            self.diagnosed.insert(uri.clone());
            self.published
                .insert(uri, message["params"]["diagnostics"].clone());
        }
        Some(message)
    }

    /// Servers ask their client things (`workspace/configuration`,
    /// `client/registerCapability`) and wait: every one gets an empty answer.
    async fn answer_server(&mut self, request: &Value) {
        let Some(id) = request.get("id") else {
            return;
        };
        let sections = request["params"]["items"].as_array().map_or(0, Vec::len);
        let result = match request["method"].as_str() {
            Some("workspace/configuration") => json!(vec![Value::Null; sections]),
            _ => Value::Null,
        };
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}))
            .await;
    }

    async fn initialize(&mut self) {
        let deadline = Instant::now() + self.patience;
        let params = json!({
            "processId": std::process::id(),
            "rootUri": self.project.as_str().trim_end_matches('/'),
            "workspaceFolders": [{
                "uri": self.project.as_str().trim_end_matches('/'),
                "name": "fixture",
            }],
            // jdtls answers signature help only when it is switched on.
            "initializationOptions": {
                "settings": {"java": {
                    "signatureHelp": {"enabled": true},
                    "configuration": java_runtimes(self.java_home.as_deref()),
                }},
                // Without it jdtls answers nothing for a declaration in the
                // JDK or a library, which an editor opens through `jdt://`.
                "extendedClientCapabilities": {"classFileContentsSupport": true},
            },
            "capabilities": {
                "textDocument": {
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    // What VS Code declares: an answer is checked the way an
                    // editor would use it, snippets, label details and the
                    // list's item defaults included.
                    "completion": {
                        "contextSupport": true,
                        "completionItem": {
                            "snippetSupport": true,
                            "commitCharactersSupport": true,
                            "documentationFormat": ["markdown", "plaintext"],
                            "deprecatedSupport": true,
                            "preselectSupport": true,
                            "tagSupport": {"valueSet": [1]},
                            "insertReplaceSupport": true,
                            "resolveSupport": {"properties": [
                                "documentation", "detail", "additionalTextEdits",
                            ]},
                            "insertTextModeSupport": {"valueSet": [1, 2]},
                            "labelDetailsSupport": true,
                        },
                        "completionList": {"itemDefaults": [
                            "commitCharacters", "editRange", "insertTextFormat",
                            "insertTextMode", "data",
                        ]},
                    },
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                    "rename": {"prepareSupport": true},
                    "signatureHelp": {
                        "contextSupport": true,
                        "signatureInformation": {
                            "documentationFormat": ["markdown", "plaintext"],
                            "parameterInformation": {"labelOffsetSupport": true},
                            "activeParameterSupport": true,
                        },
                    },
                    "codeAction": {
                        "codeActionLiteralSupport": {"codeActionKind": {"valueSet": [
                            "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                            "refactor.rewrite", "source", "source.organizeImports",
                        ]}},
                    },
                    "inlayHint": {},
                    "codeLens": {},
                    "callHierarchy": {},
                    "typeHierarchy": {},
                    "selectionRange": {},
                    "formatting": {},
                    "rangeFormatting": {},
                    "semanticTokens": {
                        "requests": {"full": true},
                        "tokenTypes": [],
                        "tokenModifiers": [],
                        "formats": ["relative"],
                    },
                },
                // Progress while a project is imported, for whoever watches.
                "window": {"workDoneProgress": true},
                "workspace": {
                    "workspaceEdit": {
                        "documentChanges": true,
                        "resourceOperations": ["create", "rename", "delete"],
                    },
                    "symbol": {},
                    "configuration": true,
                    "didChangeWatchedFiles": {"dynamicRegistration": true},
                    "workspaceFolders": true,
                },
            },
        });
        let answer = self
            .request("initialize", params, OnError::Panic, deadline)
            .await;
        self.capabilities = answer["capabilities"].clone();
        self.notify("initialized", json!({})).await;
    }

    async fn did_open(&mut self, path: &str, text: &str) {
        let language = Path::new(path)
            .extension()
            .and_then(|extension| extension.to_str())
            .map_or("java", |extension| match extension {
                "kt" | "kts" => "kotlin",
                "swift" => "swift",
                _ => "java",
            });
        let document = json!({
            "uri": self.uri(path),
            "languageId": language,
            "version": 1,
            "text": text,
        });
        self.notify("textDocument/didOpen", json!({"textDocument": document}))
            .await;
    }
}

/// What a message from the server tells a person watching: a status, a log
/// line, a progress report. Empty for everything else.
fn what_it_says(message: &Value) -> String {
    let params = &message["params"];
    let text = |value: &Value| value.as_str().unwrap_or_default().trim().to_owned();
    match message["method"].as_str().unwrap_or_default() {
        "window/logMessage" | "window/showMessage" => text(&params["message"]),
        "language/status" => format!("{}: {}", text(&params["type"]), text(&params["message"])),
        "$/progress" => {
            let value = &params["value"];
            let parts: Vec<String> = [text(&value["title"]), text(&value["message"])]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect();
            let percentage = value["percentage"]
                .as_u64()
                .map(|percentage| format!(" ({percentage}%)"))
                .unwrap_or_default();
            match value["kind"].as_str() {
                Some("end") if parts.is_empty() => "done".to_owned(),
                _ if parts.is_empty() => String::new(),
                _ => format!("{}{percentage}", parts.join(" — ")),
            }
        }
        _ => String::new(),
    }
}

/// `directory` as a `file://` URL ending in `/`, so a fixture path joins
/// onto it.
/// `value` with every string's `prefixes` replaced, in order; the keys of
/// an object are strings too (a rename's `changes` is keyed by URI).
fn mask(value: &Value, prefixes: &[(String, String)]) -> Value {
    let text = |text: &str| {
        prefixes
            .iter()
            .fold(libraries_named(text, prefixes), |text, (from, to)| {
                text.replace(from, to)
            })
    };
    match value {
        Value::String(string) => Value::String(text(string)),
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| mask(item, prefixes)).collect())
        }
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .map(|(key, field)| (text(key), mask(field, prefixes)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// `text` with every place in the JDK or a library in it — a whole `uri`,
/// or a link inside hover markdown — named as [`library_place`] names it,
/// so jdtls's `jdt://contents/…?=<project>/<JDK path>` and javak-lsp's
/// extracted `file:///…/sources/…` compare equal, and neither holds a path
/// of the machine that recorded it. A place below a masked directory (the
/// fixture, its project) is the fixture's, not a library's, and is left.
fn libraries_named(text: &str, prefixes: &[(String, String)]) -> String {
    const STARTS: [&str; 3] = ["jdt://contents/", "file://", "jar://"];
    // Where a URI ends inside markdown or a signature: a link's `)`, a
    // quote, a space.
    let ends = |c: char| c.is_whitespace() || matches!(c, ')' | ']' | '"' | '\'' | '`' | '<' | '>');
    let mut named = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = STARTS.iter().filter_map(|scheme| rest.find(scheme)).min() {
        named.push_str(&rest[..start]);
        let uri = &rest[start..];
        let length = uri.find(ends).unwrap_or(uri.len());
        let (uri, after) = uri.split_at(length);
        let ours = prefixes
            .iter()
            .any(|(from, _)| uri.starts_with(from.as_str()));
        match library_place(uri).filter(|_| !ours) {
            Some(place) => named.push_str(&place),
            None => named.push_str(uri),
        }
        rest = after;
    }
    named.push_str(rest);
    named
}

#[test]
fn the_workspace_is_named_as_the_recorded_project() {
    assert_eq!(MEMORY_ROOT, format!("/{PROJECT_NAME}"));
}

#[test]
fn a_library_place_is_named_the_same_for_both_servers() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let jdtls = "jdt://contents/java.base/java.lang/String.java?=compat/%5C/usr%5C/lib%5C/jvm%5C/java-25%3Cjava.lang(String.class";
    let javak = "file:///tmp/x/sources/src-1a2b/java.base/java/lang/String.java";
    assert_eq!(
        libraries_named(jdtls, &prefixes),
        "<library>/java.base/java/lang/String.java"
    );
    assert_eq!(
        libraries_named(javak, &prefixes),
        "<library>/java.base/java/lang/String.java"
    );
    assert_eq!(
        libraries_named(
            &format!("see [String]({jdtls}) and [it]({javak})."),
            &prefixes
        ),
        "see [String](<library>/java.base/java/lang/String.java) and [it](<library>/java.base/java/lang/String.java)."
    );
}

#[test]
fn a_jar_place_names_the_jar() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let javak = "file:///tmp/x/sources/spring-web-5.3.39-sources-0123456789abcdef/org/springframework/web/Foo.java";
    assert_eq!(
        libraries_named(javak, &prefixes),
        "<library>/spring-web-5.3.39.jar/org/springframework/web/Foo.java"
    );
}

#[test]
fn a_sources_jar_place_of_the_kotlin_lsp_names_the_jar_like_javak_lsp_does() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let kotlin_lsp = "jar:///root/.gradle/caches/modules-2/files-2.1/org.jetbrains.kotlin/kotlin-stdlib/2.4.21/31672572c7a0ed30a6050ad8a607887719890381/kotlin-stdlib-2.4.21-sources.jar!/jvmMain/kotlin/String.kt";
    let javak = "file:///tmp/x/sources/kotlin-stdlib-2.4.21-sources-0123456789abcdef/jvmMain/kotlin/String.kt";
    let named = "<library>/kotlin-stdlib-2.4.21.jar/jvmMain/kotlin/String.kt";
    assert_eq!(libraries_named(kotlin_lsp, &prefixes), named);
    assert_eq!(libraries_named(javak, &prefixes), named);
    assert_eq!(
        libraries_named(
            "jar:///root/.gradle/caches/modules-2/files-2.1/io.arrow-kt/arrow-core-jvm/1.2.4/280e89f3ac4588495a48469f3b77fab7b0e4aec0/arrow-core-jvm-1.2.4-sources.jar!/commonMain/arrow/core/Either.kt",
            &prefixes
        ),
        "<library>/arrow-core-jvm-1.2.4.jar/commonMain/arrow/core/Either.kt"
    );
}

#[test]
fn a_place_in_the_jdk_sources_of_the_kotlin_lsp_names_the_module_like_javak_lsp_does() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let kotlin_lsp = "jar:///usr/lib/jvm/java-25-openjdk-amd64/lib/src.zip!/java.base/java/lang/Throwable.java";
    let javak = "file:///tmp/x/sources/src-0123456789abcdef/java.base/java/lang/Throwable.java";
    let named = "<library>/java.base/java/lang/Throwable.java";
    assert_eq!(libraries_named(kotlin_lsp, &prefixes), named);
    assert_eq!(libraries_named(javak, &prefixes), named);
}

#[test]
fn a_class_file_in_a_binary_jar_is_not_named_as_a_source_place() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let class = "jar:///root/.gradle/caches/9.8.1/generated-gradle-jars/gradle-api-9.8.1.jar!/org/gradle/declarative/dsl/schema/DataType.class";
    assert_eq!(libraries_named(class, &prefixes), class);
}

#[test]
fn a_fixture_place_is_not_a_library_place() {
    let prefixes = [("file:///tmp/case/".to_owned(), "file:///".to_owned())];
    let fixture = "file:///tmp/case/com/demo/sources/src-1/Main.java";
    assert_eq!(libraries_named(fixture, &prefixes), fixture);
    assert_eq!(
        mask(&Value::String(fixture.to_owned()), &prefixes),
        Value::String("file:///com/demo/sources/src-1/Main.java".to_owned())
    );
}

fn directory_url(directory: &Path) -> Url {
    Url::from_directory_path(directory).expect("an absolute directory")
}

/// Writes a fixture file below `directory`.
fn write_file(directory: &Path, file: &FixtureFile) {
    let path = directory.join(&file.path);
    let parent = path.parent().expect("a fixture path has a directory");
    std::fs::create_dir_all(parent).expect("the fixture directory is writable");
    std::fs::write(&path, &file.text).expect("the fixture file is writable");
}

/// This crate's server on the other end of an in-memory pipe, its
/// workspace pinned at `workspace`, reading JDK `jdk` ([`harness_jdk`]) and,
/// for a case with Kotlin files, the Kotlin stdlib sources too.
fn in_memory(workspace: PathBuf, jdk: &str, kotlin: bool) -> (Reader, Writer, Url, Host) {
    let (client_side, server_side) = tokio::io::duplex(PIPE_CAPACITY);
    let (server_reader, server_writer) = tokio::io::split(server_side);
    let root = directory_url(&workspace);
    let (service, socket) =
        crate::backend::service::service(Arc::new(pinned_indexer(workspace, jdk, kotlin)));
    let server = tokio::spawn(
        Server::new(server_reader, server_writer, socket)
            .concurrency_level(64)
            .serve(service),
    );
    let (reader, writer) = tokio::io::split(client_side);
    (Box::new(reader), Box::new(writer), root, Host(server))
}

/// An indexer whose workspace is pinned at the fixture's: it reads what is
/// below it (nothing, at [`MEMORY_ROOT`]) and nothing else — no Gradle
/// cache, not the machine's JDK, only the harness's own ([`harness_jdk`]).
/// What the server derives from the root (a file's package from its
/// directory) and what it reads below it are the fixture's alone, never
/// the directory the tests run in.
fn pinned_indexer(workspace: PathBuf, jdk: &str, kotlin: bool) -> Indexer {
    let mut indexer = Indexer::new();
    indexer.libraries = harness_jdk(jdk, kotlin);
    indexer.workspace_pinned.store(true, Ordering::Relaxed);
    let _ = indexer.workspace_root.set(workspace);
    indexer
}

/// Where the harness's JDKs are: one directory per major version, each
/// laid out as a JDK home (`25/release`, `25/lib/src.zip`). The `src.zip`
/// holds the real JDK's sources of the entries [`JDK_FILES`] lists, taken
/// from the same build jdtls was recorded with ([`rebuild_jdk`]).
const JDK_HOMES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/integrationtest/jdk");
/// The `src.zip` entries every harness JDK keeps, one per line.
const JDK_FILES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/integrationtest/jdk/files.txt"
);

/// The Kotlin stdlib sources every case with Kotlin files reads: the real,
/// unmodified files of the entries [`KOTLIN_STDLIB_FILES`] lists, cut from
/// the stdlib's `-sources.jar` the Kotlin LSP was recorded with
/// ([`rebuild_kotlin_stdlib`]). The file name is the jar's own, so a place
/// in it is named `<library>/kotlin-stdlib-2.2.20.jar/…`.
const KOTLIN_STDLIB_JAR: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/integrationtest/kotlin-stdlib/kotlin-stdlib-2.2.20-sources.jar"
);
/// The `-sources.jar` entries the harness keeps, one per line.
const KOTLIN_STDLIB_FILES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/integrationtest/kotlin-stdlib/files.txt"
);

/// Rebuilds the harness's Kotlin stdlib sources from the real jar: `KOTLIN_STDLIB_SOURCES`
/// names it (default `~/.m2/repository/org/jetbrains/kotlin/kotlin-stdlib/2.2.20/kotlin-stdlib-2.2.20-sources.jar`).
/// Run it after adding an entry to [`KOTLIN_STDLIB_FILES`]:
///
/// ```text
/// cargo test --lib integrationtest::server::rebuild_kotlin_stdlib -- --ignored
/// ```
#[test]
#[ignore = "reads the Kotlin stdlib sources jar installed on this machine; run it by hand"]
fn rebuild_kotlin_stdlib() {
    let source = std::env::var("KOTLIN_STDLIB_SOURCES").unwrap_or_else(|_| {
        format!(
            "{}/.m2/repository/org/jetbrains/kotlin/kotlin-stdlib/2.2.20/kotlin-stdlib-2.2.20-sources.jar",
            std::env::var("HOME").expect("HOME is set")
        )
    });
    let list = std::fs::read_to_string(KOTLIN_STDLIB_FILES)
        .expect("the Kotlin stdlib file list is readable");
    let mut wanted: Vec<&str> = list
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .collect();
    wanted.sort();
    wanted.dedup();
    let mut archive = zip::ZipArchive::new(
        std::fs::File::open(&source).unwrap_or_else(|error| panic!("{source} opens: {error}")),
    )
    .expect("the sources jar is a zip");
    let mut writer =
        zip::ZipWriter::new(std::fs::File::create(KOTLIN_STDLIB_JAR).expect("the zip is writable"));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(9));
    for entry in &wanted {
        let mut file = archive
            .by_name(entry)
            .unwrap_or_else(|error| panic!("{source} has no {entry}: {error}"));
        let mut text = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut text).expect("an entry is readable");
        writer.start_file(*entry, options).expect("an entry starts");
        std::io::Write::write_all(&mut writer, &text).expect("an entry is written");
    }
    writer.finish().expect("the zip is finished");
    eprintln!("kotlin stdlib: {} files from {source}", wanted.len());
}

/// The home of the harness's JDK `version`.
pub(super) fn jdk_home(version: &str) -> PathBuf {
    Path::new(JDK_HOMES).join(version)
}

type JdkCache = std::sync::Mutex<HashMap<(String, bool), (Arc<tempfile::TempDir>, Arc<Libraries>)>>;

/// The JDK every in-memory server of a case reads: `jdk_home(version)`'s
/// `src.zip`, indexed once per test run and version. A case may name
/// `String`, `List` or `Runnable` as jdtls's tests do, and its answer is
/// the same on every machine, whichever JDK (if any) is installed. Only
/// the files [`JDK_FILES`] lists are there: a type the JDK has but the
/// list leaves out is one no case may ask for.
///
/// A case with Kotlin files also reads the harness's Kotlin stdlib
/// sources ([`KOTLIN_STDLIB_JAR`]), as the Kotlin LSP reads the stdlib's
/// `-sources.jar` next to the stdlib it resolves against.
fn harness_jdk(version: &str, kotlin: bool) -> Arc<Libraries> {
    static JDKS: OnceLock<JdkCache> = OnceLock::new();
    let mut jdks = JDKS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let (_, libraries) = jdks.entry((version.to_owned(), kotlin)).or_insert_with(|| {
        let zip = jdk_home(version).join("lib/src.zip");
        assert!(
            zip.is_file(),
            "no harness JDK {version}: {} is missing (see `rebuild_jdk`)",
            zip.display()
        );
        let extracted = tempfile::tempdir().expect("a temporary directory");
        let libraries = Libraries::extracting_into(extracted.path().join("sources"));
        let mut zips = vec![zip];
        if kotlin {
            let stdlib = Path::new(KOTLIN_STDLIB_JAR);
            assert!(
                stdlib.is_file(),
                "no harness Kotlin stdlib: {} is missing (see `rebuild_kotlin_stdlib`)",
                stdlib.display()
            );
            zips.push(stdlib.to_owned());
        }
        libraries.replace(&zips);
        (Arc::new(extracted), Arc::new(libraries))
    });
    Arc::clone(libraries)
}

/// Rebuilds the harness's JDKs from real ones: for each JDK home in
/// `JDK_SOURCES` (comma separated), `src/integrationtest/jdk/<major>/`
/// gets that JDK's `release` and a `lib/src.zip` of the entries
/// [`JDK_FILES`] lists (an entry the JDK does not have is left out).
/// Run it after adding an entry, or to add a version:
///
/// ```text
/// JDK_SOURCES=/usr/lib/jvm/java-17-openjdk-amd64,/usr/lib/jvm/java-25-openjdk-amd64 \
///     cargo test --lib integrationtest::server::rebuild_jdk -- --ignored
/// ```
///
/// A JDK home without its `lib/src.zip` (Ubuntu ships it apart, in
/// `openjdk-<major>-source`) is an error: the harness must hold the
/// sources jdtls attaches, not its class files' `arg0` names.
#[test]
#[ignore = "reads JDKs installed on this machine; run it by hand"]
fn rebuild_jdk() {
    let homes = std::env::var("JDK_SOURCES").expect("JDK_SOURCES names the JDK homes to read");
    let wanted = jdk_entries();
    for home in homes
        .split(',')
        .map(str::trim)
        .filter(|home| !home.is_empty())
    {
        let home = Path::new(home);
        let release = std::fs::read_to_string(home.join("release"))
            .unwrap_or_else(|error| panic!("{}/release is readable: {error}", home.display()));
        let major = jdk_major(&release)
            .unwrap_or_else(|| panic!("{}/release names no JAVA_VERSION", home.display()));
        let source = home.join("lib/src.zip");
        let mut archive = zip::ZipArchive::new(
            std::fs::File::open(&source)
                .unwrap_or_else(|error| panic!("{} opens: {error}", source.display())),
        )
        .expect("src.zip is a zip");
        let target = jdk_home(&major);
        std::fs::create_dir_all(target.join("lib")).expect("the harness JDK is writable");
        std::fs::write(target.join("release"), &release).expect("the release file is writable");
        let mut kept = 0;
        let mut writer = zip::ZipWriter::new(
            std::fs::File::create(target.join("lib/src.zip")).expect("the zip is writable"),
        );
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(9));
        for entry in &wanted {
            let Ok(mut file) = archive.by_name(entry) else {
                eprintln!("jdk {major}: no {entry}, left out");
                continue;
            };
            let mut text = Vec::new();
            std::io::Read::read_to_end(&mut file, &mut text).expect("an entry is readable");
            writer
                .start_file(entry.as_str(), options)
                .expect("an entry starts");
            std::io::Write::write_all(&mut writer, &text).expect("an entry is written");
            kept += 1;
        }
        writer.finish().expect("the zip is finished");
        eprintln!(
            "jdk {major}: {kept} of {} files from {}",
            wanted.len(),
            home.display()
        );
    }
}

/// The entries of [`JDK_FILES`]: one path per line, `#` starting a comment.
fn jdk_entries() -> Vec<String> {
    let list = std::fs::read_to_string(JDK_FILES).expect("the JDK file list is readable");
    let mut entries: Vec<String> = list
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim())
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect();
    entries.sort();
    entries.dedup();
    entries
}

/// The major version a JDK's `release` file names: `25` of
/// `JAVA_VERSION="25.0.5.1"`, `8` of `JAVA_VERSION="1.8.0_412"`.
pub(super) fn jdk_major(release: &str) -> Option<String> {
    let version = release
        .lines()
        .find_map(|line| line.strip_prefix("JAVA_VERSION="))?
        .trim_matches('"');
    let major = match version.strip_prefix("1.") {
        Some(rest) => rest.split(['.', '_']).next()?,
        None => version.split('.').next()?,
    };
    (!major.is_empty()).then(|| major.to_owned())
}

/// The `Content-Length` framed messages `reader` carries, one per item.
fn frames(reader: Reader) -> mpsc::UnboundedReceiver<Value> {
    let (sender, receiver) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut reader = BufReader::new(reader);
        while let Some(message) = read_frame(&mut reader).await {
            if sender.send(message).is_err() {
                return;
            }
        }
    });
    receiver
}

async fn read_frame(reader: &mut BufReader<Reader>) -> Option<Value> {
    let mut length = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header).await.ok()? == 0 {
            return None;
        }
        let header = header.trim();
        if header.is_empty() {
            break;
        }
        if let Some(value) = header.strip_prefix("Content-Length:") {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; length?];
    reader.read_exact(&mut body).await.ok()?;
    serde_json::from_slice(&body).ok()
}

/// What a place in the JDK or a library is shown as: `<library>/`, then the
/// module or jar and the file's path inside it
/// (`<library>/java.base/java/lang/reflect/Array.java`). Each server has its
/// own copy of those files, and jdtls points at a class file
/// (`jdt://contents/java.base/java.lang.reflect/Array.class?…`) where
/// javak-lsp points at the source it extracted
/// (`file:///…/sources/src-…/java.base/java/lang/reflect/Array.java`), so
/// the file is what the two can agree on, not the line.
pub(super) fn library_place(uri: &str) -> Option<String> {
    if let Some(contents) = uri.strip_prefix("jdt://contents/") {
        let class = contents.split('?').next()?;
        let (container, rest) = class.split_once('/')?;
        let (package, file) = rest.rsplit_once('/')?;
        // jdtls names the class file (`Array.class`) or, since 1.5x, the
        // source file it would show (`Array.java`, the top-level class's
        // file for a nested one).
        // A Kotlin file is named with its own extension.
        if let Some(name) = file.strip_suffix(".kt") {
            return Some(format!(
                "{LIBRARY}/{container}/{}/{name}.kt",
                package.replace('.', "/")
            ));
        }
        let name = file
            .strip_suffix(".class")
            .or_else(|| file.strip_suffix(".java"))?;
        // A nested class's own class file (`Flags$StringJoiner.class`),
        // named where its class file does not say which source file it
        // comes from (compiled without `SourceFile`, as bcprov and xerces
        // are): it is in its top-level class's file.
        // Only a class file is named so; a class may begin its own name
        // with `$` (gson's `$Gson$Types`).
        let name = match (
            file.ends_with(".class"),
            name.get(1..).and_then(|rest| rest.find('$')),
        ) {
            (true, Some(at)) => &name[..at + 1],
            _ => name,
        };
        return Some(format!(
            "{LIBRARY}/{container}/{}/{name}.java",
            package.replace('.', "/")
        ));
    }
    // The Kotlin LSP points into the sources jar a library publishes
    // (`jar:///…/kotlin-stdlib-2.4.21-sources.jar!/jvmMain/kotlin/String.kt`),
    // where javak-lsp points at the same file extracted from it. The jar is
    // named as javak-lsp names it (`kotlin-stdlib-2.4.21.jar`). A class file
    // in a binary jar is no source file, and is left as it is.
    if let Some(jar) = uri.strip_prefix("jar://") {
        let (jar, inside) = jar.split_once("!/")?;
        // The JDK's own sources (`<jdk>/lib/src.zip!/java.base/java/lang/
        // Throwable.java`) are named as javak-lsp's copy of them is: by
        // module, not by where the JDK is installed.
        if jar.ends_with("/lib/src.zip") && !inside.is_empty() {
            return Some(format!("{LIBRARY}/{inside}"));
        }
        let name = jar.rsplit('/').next()?.strip_suffix("-sources.jar")?;
        if inside.is_empty() || name.is_empty() {
            return None;
        }
        return Some(format!("{LIBRARY}/{name}.jar/{inside}"));
    }
    let path = uri.strip_prefix("file://")?;
    let (_, extracted) = path.split_once("/sources/")?;
    let (folder, inside) = extracted.split_once('/')?;
    // A jar's folder is `<name>-sources-<16 hex digits>`; jdtls names the
    // jar (`spring-web-5.3.39.jar`) where the JDK has its module.
    if let Some((name, hash)) = folder.rsplit_once("-sources-")
        && !name.is_empty()
        && hash.len() == 16
        && hash.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Some(format!("{LIBRARY}/{name}.jar/{inside}"));
    }
    Some(format!("{LIBRARY}/{inside}"))
}

/// jdtls's JDKs: only `JAVA_HOME`'s, the one javak-lsp reads too, rather
/// than every JDK it can find. jdtls looks for the installed JDKs at start
/// and gives a Java 8 project the oldest that runs it (a JDK 21 beside
/// the JDK 25 both are started with): the two would answer from different
/// JDKs. Without `JAVA_HOME`, jdtls chooses as it does.
fn java_runtimes(started_with: Option<&Path>) -> Value {
    let Some(home) = started_with
        .map(Path::to_path_buf)
        .or_else(|| std::env::var_os("JAVA_HOME").map(std::path::PathBuf::from))
    else {
        return json!({});
    };
    let release = std::fs::read_to_string(home.join("release")).unwrap_or_default();
    // `1.8.0_412` is JavaSE-1.8, `25.0.1` JavaSE-25.
    let Some(major) = jdk_major(&release).map(|major| {
        if major == "8" {
            "1.8".to_owned()
        } else {
            major
        }
    }) else {
        return json!({});
    };
    // Every execution environment up to the JDK's own is this JDK: a
    // project asks for its level's (`JavaSE-1.8` for Java 8), and jdtls
    // would otherwise take another installed JDK for it.
    let newest: u32 = major.parse().unwrap_or(8);
    let mut runtimes: Vec<Value> = std::iter::once("1.8".to_owned())
        .chain((9..newest).map(|version| version.to_string()))
        .map(|version| json!({"name": format!("JavaSE-{version}"), "path": home}))
        .collect();
    runtimes.push(json!({"name": format!("JavaSE-{major}"), "path": home, "default": true}));
    json!({
        "detectJdksAtStart": false,
        "runtimes": runtimes,
    })
}

/// How [`library_place`] starts, so a place in a library is told apart.
pub(super) const LIBRARY: &str = "<library>";

/// `uri` with the symlinks of a `file:` path resolved: jdtls publishes
/// diagnostics for `/private/var/folders/…` to a file opened as
/// `/var/folders/…`, and the two must meet. Anything else is left as is.
fn resolved(uri: &str) -> String {
    Url::parse(uri)
        .ok()
        .and_then(|url| url.to_file_path().ok())
        .and_then(|path| std::fs::canonicalize(path).ok())
        .and_then(|path| Url::from_file_path(path).ok())
        .map_or_else(|| uri.to_owned(), Into::into)
}
