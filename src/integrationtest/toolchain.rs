//! Dependency sync against projects whose own build wrapper pins an old
//! (or very new) Maven or Gradle.
//!
//! javak-lsp syncs a project's libraries by running the project's own
//! `mvnw` or `gradlew`. A wrapper that pins a tool older than what the sync
//! needs must still sync, or, when sync truly cannot work, the person must
//! be told what to do. Maven and Gradle must behave the same.
//!
//! Each test writes a tiny project to a temporary directory, with a
//! wrapper pinned to one tool version, starts javak-lsp on it, and reads
//! only what any client sees: `window/showMessage` (a popup),
//! `window/logMessage`, and the answer to `textDocument/definition` on a
//! JUnit and a commons-lang3 call (a `.java` place means the library's jar
//! and its sources were resolved).
//!
//! The wrappers are small shell scripts (`mvnw`, `gradlew`) that read the
//! pinned `distributionUrl` from the usual properties file, download the
//! distribution once into `$ITEST_TOOLCHAIN_CACHE` (default
//! `~/.cache/javak-lsp/itest-toolchains`) and run it. Hosts: archive.apache.org,
//! services.gradle.org, repo1.maven.org.
//!
//! - `INTEGRATION=1 cargo test --lib integrationtest::toolchain::maven`
//!   runs the Maven cases (1 to 5 of the task).
//! - `INTEGRATION=1 INTEGRATION_SLOW=1 cargo test --lib
//!   integrationtest::toolchain::gradle -- --nocapture` runs the Gradle
//!   matrix and prints its summary table; `...::parity` runs the
//!   Maven/Gradle message-shape test.
//!
//! The JDK a wrapper runs on is the machine's `JAVA_HOME`. A Gradle too old
//! for that JDK fails in Gradle's own JVM check; the matrix table says so
//! in its `runs here` column, and the test still demands an actionable
//! message naming the version.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::time::{Instant, timeout_at};

const JUNIT: &str = "junit:junit:4.13.2";
const COMMONS_LANG: &str = "org.apache.commons:commons-lang3:3.12.0";

/// The sync is waited for at most this long (the first run downloads).
const SYNC_DEADLINE: Duration = Duration::from_secs(10 * 60);
/// How long the server must stay quiet after its sync said it is done.
const QUIET: Duration = Duration::from_secs(5);
const DECOMPILE: Duration = Duration::from_secs(15 * 60);

fn enabled(slow: bool, what: &str) -> bool {
    if std::env::var("INTEGRATION").as_deref() != Ok("1") {
        eprintln!("toolchain {what}: skipped, set INTEGRATION=1");
        return false;
    }
    if slow && std::env::var("INTEGRATION_SLOW").as_deref() != Ok("1") {
        eprintln!(
            "toolchain {what}: skipped (slow, downloads many distributions), set INTEGRATION_SLOW=1"
        );
        return false;
    }
    true
}

// ---------------------------------------------------------------- projects

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Maven,
    Gradle,
}

impl Tool {
    fn name(self) -> &'static str {
        match self {
            Tool::Maven => "Maven",
            Tool::Gradle => "Gradle",
        }
    }
}

fn distribution_url(tool: Tool, version: &str) -> String {
    match tool {
        Tool::Maven => {
            let major = if version.starts_with("2.") { 2 } else { 3 };
            format!(
                "https://archive.apache.org/dist/maven/maven-{major}/{version}/binaries/apache-maven-{version}-bin.tar.gz"
            )
        }
        Tool::Gradle => {
            format!("https://services.gradle.org/distributions/gradle-{version}-bin.zip")
        }
    }
}

const MVNW: &str = r#"#!/bin/sh
# Test wrapper: runs the Maven pinned in .mvn/wrapper/maven-wrapper.properties.
set -e
dir=$(cd "$(dirname "$0")" && pwd)
url=$(sed -n 's/^distributionUrl=//p' "$dir/.mvn/wrapper/maven-wrapper.properties" | tr -d '\r')
cache=${ITEST_TOOLCHAIN_CACHE:-$HOME/.cache/javak-lsp/itest-toolchains}
name=${url##*/}
base=${name%-bin.*}
home=$cache/$base
if [ ! -x "$home/bin/mvn" ]; then
  mkdir -p "$cache"
  tmp=$(mktemp -d "$cache/.dl.XXXXXX")
  curl -fsSL "$url" -o "$tmp/$name" >&2
  tar -xzf "$tmp/$name" -C "$tmp" >&2
  [ -d "$home" ] || mv "$tmp/$base" "$home"
  rm -rf "$tmp"
fi
exec "$home/bin/mvn" "$@"
"#;

const GRADLEW: &str = r#"#!/bin/sh
# Test wrapper: runs the Gradle pinned in gradle/wrapper/gradle-wrapper.properties.
set -e
dir=$(cd "$(dirname "$0")" && pwd)
url=$(sed -n 's/^distributionUrl=//p' "$dir/gradle/wrapper/gradle-wrapper.properties" | tr -d '\r' | sed 's#\\##g')
cache=${ITEST_TOOLCHAIN_CACHE:-$HOME/.cache/javak-lsp/itest-toolchains}
name=${url##*/}
base=${name%-bin.*}
home=$cache/$base
if [ ! -x "$home/bin/gradle" ]; then
  mkdir -p "$cache"
  tmp=$(mktemp -d "$cache/.dl.XXXXXX")
  curl -fsSL "$url" -o "$tmp/$name" >&2
  unzip -q "$tmp/$name" -d "$tmp" >&2
  [ -d "$home" ] || mv "$tmp/$base" "$home"
  rm -rf "$tmp"
fi
exec "$home/bin/gradle" "$@"
"#;

const MAIN_JAVA: &str = "package demo;

import org.apache.commons.lang3.StringUtils;
import org.junit.Assert;

public class Main {
    public static void main(String[] args) {
        Assert.assertTrue(StringUtils.isEmpty(\"\"));
    }
}
";

/// Where the checks ask for a definition: the symbol and the file its
/// source must be in.
const DEFINITIONS: &[(&str, &str)] = &[
    ("assertTrue", "Assert.java"),
    ("isEmpty", "StringUtils.java"),
];

fn write(path: &Path, text: &str, executable: bool) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    if executable {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn pom(extra: &str) -> String {
    let (j, c) = (
        JUNIT.split(':').collect::<Vec<_>>(),
        COMMONS_LANG.split(':').collect::<Vec<_>>(),
    );
    format!(
        "<project xmlns=\"http://maven.apache.org/POM/4.0.0\">
  <modelVersion>4.0.0</modelVersion>
  <groupId>demo</groupId><artifactId>demo</artifactId><version>1.0</version>
  <properties>
    <maven.compiler.source>8</maven.compiler.source>
    <maven.compiler.target>8</maven.compiler.target>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
  <dependencies>
    <dependency><groupId>{}</groupId><artifactId>{}</artifactId><version>{}</version></dependency>
    <dependency><groupId>{}</groupId><artifactId>{}</artifactId><version>{}</version></dependency>
  </dependencies>
{extra}</project>
",
        j[0], j[1], j[2], c[0], c[1], c[2]
    )
}

/// A Maven project whose `mvnw` pins `version`. `extra` goes into the pom.
fn maven_project(version: &str, extra: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("demo");
    write(&root.join("pom.xml"), &pom(extra), false);
    write(&root.join("src/main/java/demo/Main.java"), MAIN_JAVA, false);
    write(&root.join("mvnw"), MVNW, true);
    write(
        &root.join(".mvn/wrapper/maven-wrapper.properties"),
        &format!(
            "distributionUrl={}\n",
            distribution_url(Tool::Maven, version)
        ),
        false,
    );
    dir
}

fn gradle_project(version: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("demo");
    write(
        &root.join("settings.gradle"),
        "rootProject.name = 'demo'\n",
        false,
    );
    write(
        &root.join("build.gradle"),
        &format!(
            "plugins {{ id 'java' }}
repositories {{ maven {{ url 'https://repo1.maven.org/maven2' }} }}
dependencies {{
    implementation '{JUNIT}'
    implementation '{COMMONS_LANG}'
}}
"
        ),
        false,
    );
    write(&root.join("src/main/java/demo/Main.java"), MAIN_JAVA, false);
    write(&root.join("gradlew"), GRADLEW, true);
    write(
        &root.join("gradle/wrapper/gradle-wrapper.properties"),
        &format!(
            "distributionUrl={}\n",
            distribution_url(Tool::Gradle, version).replace(':', "\\:")
        ),
        false,
    );
    dir
}

fn root_of(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("demo")
}

/// Downloads the pinned distribution (so the sync is not timed by it) and
/// says whether it starts on this machine's JDK, with its first output
/// line.
fn warm_up(tool: Tool, root: &Path) -> (bool, String) {
    let (script, flag) = match tool {
        Tool::Maven => ("mvnw", "-v"),
        Tool::Gradle => ("gradlew", "--version"),
    };
    let output = Command::new(root.join(script))
        .arg(flag)
        .current_dir(root)
        .output()
        .expect("the wrapper starts");
    let text = String::from_utf8_lossy(&output.stdout).to_string()
        + &String::from_utf8_lossy(&output.stderr);
    let line = text
        .lines()
        .find(|line| {
            line.contains("rror") || line.starts_with("Gradle") || line.starts_with("Apache Maven")
        })
        .unwrap_or("")
        .trim()
        .to_owned();
    (output.status.success(), line)
}

// ------------------------------------------------------------------ client

struct Popup {
    kind: u64,
    text: String,
}

struct Outcome {
    popups: Vec<Popup>,
    logs: Vec<String>,
    /// `(symbol, file the definition is in)` for each [`DEFINITIONS`] entry.
    definitions: Vec<(String, Option<String>)>,
    synced: bool,
}

impl Outcome {
    /// The popups that talk about the dependency sync going wrong.
    fn failure_popups(&self) -> Vec<&Popup> {
        self.popups
            .iter()
            .filter(|popup| {
                let text = popup.text.to_lowercase();
                (text.contains("sync") || text.contains("dependenc"))
                    && (popup.kind <= 2 || text.contains("fail"))
            })
            .collect()
    }

    fn resolved(&self) -> bool {
        self.definitions.iter().all(|(_, place)| place.is_some())
    }

    fn describe(&self) -> String {
        let popups: Vec<String> = self
            .popups
            .iter()
            .map(|p| format!("[{}] {}", p.kind, p.text))
            .collect();
        let defs: Vec<String> = self
            .definitions
            .iter()
            .map(|(s, p)| format!("{s} -> {}", p.as_deref().unwrap_or("nothing")))
            .collect();
        format!(
            "popups: {popups:?}\ndefinitions: {defs:?}\nsynced: {}",
            self.synced
        )
    }
}

fn javak_command() -> String {
    if let Ok(command) = std::env::var("JAVAK_LSP_CMD") {
        return command;
    }
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    ["release", "debug"]
        .iter()
        .map(|profile| target.join(profile).join("javak-lsp"))
        .find(|binary| binary.is_file())
        .expect("no javak-lsp binary: run `cargo build --release` or set JAVAK_LSP_CMD")
        .to_string_lossy()
        .into_owned()
}

async fn frame(reader: &mut BufReader<tokio::process::ChildStdout>) -> Option<Value> {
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

async fn send(writer: &mut tokio::process::ChildStdin, message: Value) {
    let body = message.to_string();
    let _ = writer
        .write_all(format!("Content-Length: {}\r\n\r\n{body}", body.len()).as_bytes())
        .await;
    let _ = writer.flush().await;
}

fn path_url(path: &Path) -> String {
    format!("file://{}", path.display())
}

/// Starts javak-lsp on `root`, waits until its dependency sync has said it
/// is done (or failed) and has been quiet, then asks for the definitions.
async fn run_javak(root: &Path) -> Outcome {
    let command = javak_command();
    let mut words = command.split_whitespace();
    let mut child = tokio::process::Command::new(words.next().unwrap())
        .args(words)
        .current_dir(root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("javak-lsp starts");
    let mut writer = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let (sender, mut incoming) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        while let Some(message) = frame(&mut reader).await {
            if sender.send(message).is_err() {
                return;
            }
        }
    });

    let uri = path_url(root);
    let mut outcome = Outcome {
        popups: vec![],
        logs: vec![],
        definitions: vec![],
        synced: false,
    };
    let mut next_id = 0u64;
    macro_rules! request {
        ($method:expr, $params:expr, $wait:expr) => {{
            next_id += 1;
            let id = next_id;
            send(&mut writer, json!({"jsonrpc":"2.0","id":id,"method":$method,"params":$params})).await;
            let deadline = Instant::now() + $wait;
            let mut result = Value::Null;
            while let Ok(Some(message)) = timeout_at(deadline, incoming.recv()).await {
                if message.get("method").is_some() {
                    answer(&mut writer, &message, &mut outcome).await;
                } else if message["id"] == json!(id) {
                    result = message.get("result").cloned().unwrap_or(Value::Null);
                    break;
                }
            }
            result
        }};
    }
    request!(
        "initialize",
        json!({
            "processId": std::process::id(),
            "rootUri": uri,
            "workspaceFolders": [{"uri": uri, "name": "demo"}],
            "capabilities": {
                "window": {"workDoneProgress": true, "showMessage": {}},
                "workspace": {"configuration": true, "workspaceFolders": true},
            },
        }),
        Duration::from_secs(60)
    );
    send(
        &mut writer,
        json!({"jsonrpc":"2.0","method":"initialized","params":{}}),
    )
    .await;

    // The sync.
    let started = Instant::now();
    let hard = started + SYNC_DEADLINE;
    let mut quiet_until: Option<Instant> = None;
    loop {
        let wait = quiet_until.map_or(hard, |until| until.min(hard));
        match timeout_at(wait, incoming.recv()).await {
            Err(_) => break,
            Ok(None) => break,
            Ok(Some(message)) => {
                let said = answer(&mut writer, &message, &mut outcome).await;
                let said = said.to_lowercase();
                if said.contains("dependencies synced") || said.contains("dependency sync failed") {
                    outcome.synced = true;
                    quiet_until = Some(Instant::now() + QUIET);
                } else if said.contains("decompiling the libraries") {
                    quiet_until = Some(Instant::now() + DECOMPILE);
                } else if quiet_until.is_some() {
                    quiet_until = Some(Instant::now() + QUIET);
                }
            }
        }
    }

    // What the libraries resolved to.
    let file = root.join("src/main/java/demo/Main.java");
    let file_uri = path_url(&file);
    send(
        &mut writer,
        json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{
            "uri": file_uri, "languageId": "java", "version": 1, "text": MAIN_JAVA}}}),
    )
    .await;
    for (symbol, expected_file) in DEFINITIONS {
        let (line, column) = MAIN_JAVA
            .lines()
            .enumerate()
            .find_map(|(line, text)| text.find(symbol).map(|column| (line, column + 1)))
            .unwrap();
        let mut place = None;
        let deadline = Instant::now() + Duration::from_secs(10);
        while place.is_none() && Instant::now() < deadline {
            let result = request!(
                "textDocument/definition",
                json!({"textDocument":{"uri": file_uri}, "position":{"line": line, "character": column}}),
                Duration::from_secs(10)
            );
            let locations = match result {
                Value::Array(items) => items,
                Value::Null => vec![],
                single => vec![single],
            };
            place = locations
                .iter()
                .filter_map(|l| l["uri"].as_str().or_else(|| l["targetUri"].as_str()))
                .find(|uri| uri.ends_with(expected_file))
                .map(str::to_owned);
            if place.is_none() {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        outcome.definitions.push(((*symbol).to_owned(), place));
    }
    // Anything shown while the definitions were asked.
    while let Ok(Some(message)) =
        timeout_at(Instant::now() + Duration::from_millis(300), incoming.recv()).await
    {
        answer(&mut writer, &message, &mut outcome).await;
    }
    send(
        &mut writer,
        json!({"jsonrpc":"2.0","id":9999,"method":"shutdown","params":null}),
    )
    .await;
    send(&mut writer, json!({"jsonrpc":"2.0","method":"exit"})).await;
    outcome
}

/// Records a server message and answers a server request; returns what
/// the message says.
async fn answer(
    writer: &mut tokio::process::ChildStdin,
    message: &Value,
    outcome: &mut Outcome,
) -> String {
    let params = &message["params"];
    let mut said = String::new();
    match message["method"].as_str().unwrap_or_default() {
        "window/showMessage" => {
            said = params["message"].as_str().unwrap_or_default().to_owned();
            outcome.popups.push(Popup {
                kind: params["type"].as_u64().unwrap_or(3),
                text: said.clone(),
            });
        }
        "window/logMessage" => {
            said = params["message"].as_str().unwrap_or_default().to_owned();
            outcome.logs.push(said.clone());
        }
        "$/progress" => {
            said = params["value"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_owned();
        }
        _ => {}
    }
    if let Some(id) = message.get("id") {
        let items = params["items"].as_array().map_or(0, Vec::len);
        let result = match message["method"].as_str() {
            Some("workspace/configuration") => json!(vec![Value::Null; items]),
            _ => Value::Null,
        };
        send(writer, json!({"jsonrpc":"2.0","id":id,"result":result})).await;
    }
    said
}

fn sync(root: &Path) -> Outcome {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(run_javak(root))
}

// --------------------------------------------------------------- assertions

/// The shape of an actionable "tool too old" message: names the version
/// found, names a minimum (another version number), says what to upgrade.
fn too_old_shape(message: &str, found: &str, tool: Tool) -> Result<(), String> {
    let lower = message.to_lowercase();
    let mut problems = vec![];
    if !message.contains(found) {
        problems.push(format!(
            "does not name the {} version found ({found})",
            tool.name()
        ));
    }
    let other_version = message
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|word| {
            word.contains('.') && word.chars().next().is_some_and(|c| c.is_ascii_digit())
        })
        .any(|word| word.trim_end_matches('.') != found);
    if !other_version {
        problems.push("does not name a minimum (or supported) version".into());
    }
    if !(lower.contains("minimum")
        || lower.contains("at least")
        || lower.contains("requires")
        || lower.contains("supported"))
    {
        problems.push("does not say the version is a minimum / supported range".into());
    }
    if !(lower.contains("upgrade") || lower.contains("update"))
        || !lower.contains(&tool.name().to_lowercase())
    {
        problems.push(format!("does not say to upgrade {}", tool.name()));
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("; "))
    }
}

fn assert_synced(outcome: &Outcome) {
    let failures = outcome.failure_popups();
    assert!(
        failures.is_empty(),
        "a sync-failed popup was shown: {:?}\n{}",
        failures.iter().map(|p| &p.text).collect::<Vec<_>>(),
        outcome.describe()
    );
    assert!(
        outcome.resolved(),
        "jars and sources not resolved (definitions must land in Assert.java and StringUtils.java)\n{}",
        outcome.describe()
    );
}

// -------------------------------------------------------------------- Maven

mod maven {
    use super::*;

    fn sync_with_maven(version: &str) {
        let project = maven_project(version, "");
        let root = root_of(&project);
        let (runs, line) = warm_up(Tool::Maven, &root);
        assert!(runs, "Maven {version} does not start on this JDK: {line}");
        assert_synced(&sync(&root));
    }

    /// 1. Regression guard: a current Maven wrapper syncs.
    #[test]
    fn wrapper_3_9_9_syncs() {
        if enabled(false, "maven 3.9.9") {
            sync_with_maven("3.9.9");
        }
    }

    /// 2. Maven 3.6.3, the oldest Maven maven-dependency-plugin 3.8.1
    ///    accepts, syncs.
    #[test]
    fn wrapper_3_6_3_syncs() {
        if enabled(false, "maven 3.6.3") {
            sync_with_maven("3.6.3");
        }
    }

    /// 3. Maven 3.6.0 is older than maven-dependency-plugin 3.8.1 allows
    ///    ("requires Maven version 3.6.3"). The sync must still succeed with
    ///    the same dependencies, without a "dependency sync failed" popup.
    #[test]
    fn wrapper_3_6_0_syncs() {
        if enabled(false, "maven 3.6.0") {
            sync_with_maven("3.6.0");
        }
    }

    /// 4. Same for Maven 3.5.4.
    #[test]
    fn wrapper_3_5_4_syncs() {
        if enabled(false, "maven 3.5.4") {
            sync_with_maven("3.5.4");
        }
    }

    /// 5. Sync cannot work: a dependency that only an unreachable
    ///    repository could serve. One clear message, naming the real cause
    ///    (the repository that could not be reached), not Maven's output.
    #[test]
    fn unreachable_repository_is_one_clear_message() {
        if !enabled(false, "maven unreachable repository") {
            return;
        }
        let extra = "  <repositories><repository><id>qa-unreachable</id>
    <url>http://127.0.0.1:9/repo</url></repository></repositories>
";
        let project = maven_project("3.9.9", "");
        // The same project plus a dependency only the dead repository has.
        let mut text = pom(extra);
        text = text.replace(
            "  </dependencies>",
            "    <dependency><groupId>qa.unreachable</groupId><artifactId>ghost</artifactId><version>1.0</version></dependency>\n  </dependencies>",
        );
        let root = root_of(&project);
        write(&root.join("pom.xml"), &text, false);
        warm_up(Tool::Maven, &root);
        let outcome = sync(&root);
        let failures = outcome.failure_popups();
        assert_eq!(
            failures.len(),
            1,
            "exactly one message about the failed sync expected\n{}",
            outcome.describe()
        );
        let message = &failures[0].text;
        let lower = message.to_lowercase();
        assert!(
            message.contains("127.0.0.1"),
            "the message must name the repository that could not be reached (127.0.0.1:9): {message:?}"
        );
        assert!(
            lower.contains("unreachable")
                || lower.contains("refused")
                || lower.contains("could not transfer")
                || lower.contains("connect"),
            "the message must say the repository could not be reached: {message:?}"
        );
        for raw in [
            "[ERROR]",
            "[Help",
            "\n\tat ",
            "exited with exit status",
            "-> [",
            "BUILD FAILURE",
        ] {
            assert!(
                !message.contains(raw),
                "the message echoes raw Maven output ({raw:?}): {message:?}"
            );
        }
        assert!(
            message.len() <= 600 && message.lines().count() <= 4,
            "not a single short message: {message:?}"
        );
    }
}

// ------------------------------------------------------------------- Gradle

mod gradle {
    use super::*;

    /// The newest final release of a major version, from services.gradle.org.
    fn latest(major: u32, fallback: &str) -> String {
        let output = Command::new("curl")
            .args(["-fsSL", "https://services.gradle.org/versions/all"])
            .output();
        let Ok(output) = output else {
            return fallback.to_owned();
        };
        let Ok(Value::Array(versions)) = serde_json::from_slice::<Value>(&output.stdout) else {
            return fallback.to_owned();
        };
        versions
            .iter()
            .filter(|v| {
                !v["snapshot"].as_bool().unwrap_or(true)
                    && !v["nightly"].as_bool().unwrap_or(true)
                    && v["rcFor"].as_str() == Some("")
                    && v["milestoneFor"].as_str() == Some("")
                    && v["activeRc"].as_bool() == Some(false)
            })
            .filter_map(|v| v["version"].as_str())
            .filter(|v| v.split('.').next() == Some(&major.to_string()))
            .max_by_key(|v| {
                v.split('.')
                    .map(|n| n.parse::<u32>().unwrap_or(0))
                    .collect::<Vec<_>>()
            })
            .unwrap_or(fallback)
            .to_owned()
    }

    /// 6 and 7. One row per pinned wrapper. A row passes when the sync
    /// succeeds with the same dependencies as every other row (the tool is
    /// supported), or when javak-lsp shows one actionable message naming
    /// the Gradle version found, the supported range and what to upgrade
    /// (the tool is too old for javak-lsp's sync, which passes
    /// `--no-configuration-cache` and needs a Gradle that knows it). A row
    /// with neither (no sync, no message, or a raw Gradle stack) fails.
    /// The printed table is the record of the real supported range; its
    /// `runs here` column says whether the wrapper starts on this JDK at
    /// all (old Gradle does not start on a new JDK, and a message is
    /// still owed).
    #[test]
    fn wrapper_matrix() {
        if !enabled(true, "gradle matrix") {
            return;
        }
        let versions = [
            "5.6.4".to_owned(),
            "6.0.1".to_owned(),
            "6.9.4".to_owned(),
            "7.6.6".to_owned(),
            latest(8, "8.14.3"),
            latest(9, "9.9.4"),
        ];
        let mut rows = vec![];
        let mut failures = vec![];
        for version in &versions {
            let project = gradle_project(version);
            let root = root_of(&project);
            let (runs, line) = warm_up(Tool::Gradle, &root);
            let outcome = sync(&root);
            let popups = outcome.failure_popups();
            let (pass, detail) = if popups.is_empty() && outcome.resolved() {
                (true, "synced".to_owned())
            } else if popups.len() == 1 {
                match too_old_shape(&popups[0].text, version, Tool::Gradle) {
                    Ok(()) => (true, format!("actionable: {}", popups[0].text)),
                    Err(why) => (
                        false,
                        format!("message not actionable ({why}): {}", popups[0].text),
                    ),
                }
            } else if popups.is_empty() {
                (
                    false,
                    format!("no sync and no message\n{}", outcome.describe()),
                )
            } else {
                (
                    false,
                    format!(
                        "{} messages: {:?}",
                        popups.len(),
                        popups.iter().map(|p| &p.text).collect::<Vec<_>>()
                    ),
                )
            };
            let detail_line = detail
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(160)
                .collect::<String>();
            rows.push(format!(
                "| {version:<8} | {:<4} | {:<9} | {detail_line}",
                if pass { "PASS" } else { "FAIL" },
                if runs { "yes" } else { "no" },
            ));
            if !pass {
                failures.push(format!(
                    "Gradle {version} (wrapper runs here: {runs}; {line}): {detail}"
                ));
            }
        }
        eprintln!("\n| version  | res  | runs here | message");
        for row in &rows {
            eprintln!("{row}");
        }
        assert!(
            failures.is_empty(),
            "{} of {} wrappers fail:\n{}",
            failures.len(),
            versions.len(),
            failures.join("\n")
        );
    }
}

// ------------------------------------------------------------------- parity

mod parity {
    use super::*;

    /// Maven and Gradle too old for the sync (3.0.5 and 4.10.3 are older
    /// than anything a sync can reasonably support) must be reported in the
    /// same shape: the version found, the minimum needed, and which tool to
    /// upgrade. A sync that succeeds fails this test: the fixture is then
    /// no longer "too old" and the version must be lowered.
    #[test]
    fn too_old_message_has_one_shape_in_both_tools() {
        if !enabled(true, "parity") {
            return;
        }
        let mut problems = vec![];
        for (tool, version, project) in [
            (Tool::Maven, "2.2.1", maven_project("2.2.1", "")),
            (Tool::Gradle, "6.9.4", gradle_project("6.9.4")),
        ] {
            let root = root_of(&project);
            warm_up(tool, &root);
            let outcome = sync(&root);
            let popups = outcome.failure_popups();
            if popups.len() != 1 {
                problems.push(format!(
                    "{} {version}: expected exactly one too-old message, got {}\n{}",
                    tool.name(),
                    popups.len(),
                    outcome.describe()
                ));
                continue;
            }
            if let Err(why) = too_old_shape(&popups[0].text, version, tool) {
                problems.push(format!(
                    "{} {version}: {why}: {:?}",
                    tool.name(),
                    popups[0].text
                ));
            }
        }
        assert!(problems.is_empty(), "{}", problems.join("\n"));
    }
}
