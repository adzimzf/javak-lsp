//! Getting a project and the two servers ready: the clone, its libraries,
//! and where jdtls and javak-lsp are.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::catalog::{Build, Repo};

/// How long the build tool may take to fetch a project's libraries before
/// it is stopped and the servers import what is there.
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// The jdtls milestone downloaded when none is installed.
const JDTLS_VERSION: &str = "1.63.0";

/// The Kotlin LSP (JetBrains) release downloaded when none is installed:
/// the standalone archive of this build, which carries its own JVM.
const KOTLIN_LSP_VERSION: &str = "271.3588.0";

/// The Lombok jdtls loads as a Java agent, as vscode-java does with the
/// one it bundles.
const LOMBOK_VERSION: &str = "1.18.48";

/// A server: the program and the arguments it starts with.
#[derive(Clone)]
pub(super) struct ServerCommand {
    pub(super) program: String,
    pub(super) arguments: Vec<String>,
}

impl ServerCommand {
    fn parse(command: &str) -> Self {
        let mut words = command.split_whitespace().map(str::to_owned);
        let program = words.next().expect("a command is not empty");
        Self {
            program,
            arguments: words.collect(),
        }
    }
}

/// Clones `repo` into `destination` at its revision, one commit deep, and
/// returns the commit it got.
pub(super) fn clone(repo: &Repo, destination: &Path) -> String {
    run(
        Command::new("git")
            .args([
                "-c",
                "advice.detachedHead=false",
                "clone",
                "--quiet",
                "--depth",
                "1",
            ])
            .args(["--branch", repo.rev, repo.url])
            .arg(destination),
        "git clone",
    )
    .unwrap_or_else(|error| panic!("{}: {error}", repo.name));
    for file in repo.remove {
        let _ = std::fs::remove_file(destination.join(file));
    }
    let head = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(destination)
        .output()
        .expect("git runs");
    String::from_utf8_lossy(&head.stdout).trim().to_owned()
}

/// Asks the project's build tool for its libraries and their sources, so
/// neither server is the one that pays for the download. A failure is
/// reported and not fatal: each server still imports what it can.
pub(super) fn fetch_dependencies(repo: &Repo, project: &Path, environment: &[(String, String)]) {
    let nested = build_directory(repo, project);
    let project = nested.as_path();
    let started = std::time::Instant::now();
    let outcome = match repo.build {
        Build::Maven => {
            eprintln!("  fetching libraries with maven…");
            run_logged(
                Command::new(maven(project))
                    .args(["-B", "-DskipTests"])
                    // Maven waits 30 minutes for a stalled download by
                    // default; give up on one sooner and try it again.
                    .args([
                        "-Daether.connector.connectTimeout=15000",
                        "-Daether.connector.requestTimeout=60000",
                        "-Daether.connector.http.retryHandler.count=3",
                    ])
                    // In a multi-module project a module's libraries
                    // include its sibling modules, which no repository
                    // has: Maven hands them over from the reactor only
                    // once their `compile` phase has run. Running the
                    // phase with the compiler skipped is enough, and
                    // works where compiling would not (an annotation
                    // processor too old for the JDK, such as Lombok).
                    .args(["-Dmaven.main.skip=true", "compile"])
                    .args(["dependency:resolve", "dependency:sources"])
                    .envs(environment.iter().map(|(name, value)| (name, value)))
                    .current_dir(project),
                "maven",
            )
        }
        Build::Gradle => {
            eprintln!("  fetching libraries with gradle…");
            run_logged(
                Command::new(gradle(project))
                    .args(["--no-daemon", "--console=plain", "dependencies"])
                    .envs(environment.iter().map(|(name, value)| (name, value)))
                    .current_dir(project),
                "gradle",
            )
        }
    };
    match outcome {
        Ok(()) => eprintln!(
            "  libraries fetched in {:.1}s",
            started.elapsed().as_secs_f64()
        ),
        Err(error) => eprintln!(
            "{}: fetching libraries failed, going on: {error}",
            repo.name
        ),
    }
}

/// Where the build is: `project`, or the one folder below it that holds a
/// build when the root has none (eladmin keeps its backend in `eladmin/`),
/// as the servers find it themselves.
pub(super) fn build_directory(repo: &Repo, project: &Path) -> PathBuf {
    let files: &[&str] = match repo.build {
        Build::Maven => &["pom.xml"],
        Build::Gradle => &[
            "build.gradle",
            "build.gradle.kts",
            "settings.gradle",
            "settings.gradle.kts",
        ],
    };
    let holds_build = |directory: &Path| files.iter().any(|file| directory.join(file).is_file());
    if holds_build(project) {
        return project.to_owned();
    }
    let mut holders = std::fs::read_dir(project)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir() && holds_build(path));
    match (holders.next(), holders.next()) {
        (Some(only), None) => only,
        _ => project.to_owned(),
    }
}

fn maven(project: &Path) -> PathBuf {
    let wrapper = project.join("mvnw");
    if wrapper.is_file() {
        make_executable(&wrapper);
        return wrapper;
    }
    PathBuf::from("mvn")
}

fn gradle(project: &Path) -> PathBuf {
    let wrapper = project.join("gradlew");
    if wrapper.is_file() {
        make_executable(&wrapper);
        return wrapper;
    }
    PathBuf::from("gradle")
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(metadata) = std::fs::metadata(path) {
        let mut permissions = metadata.permissions();
        permissions.set_mode(permissions.mode() | 0o755);
        let _ = std::fs::set_permissions(path, permissions);
    }
}

/// A copy of `from` at `to`, so each server reads a project nobody else
/// has touched: jdtls leaves `.project`, `.classpath` and `.settings`
/// behind, and javak-lsp must not see them.
pub(super) fn copy_project(from: &Path, to: &Path) {
    run(Command::new("cp").arg("-R").arg(from).arg(to), "cp -R")
        .unwrap_or_else(|error| panic!("copying {}: {error}", from.display()));
}

/// jdtls: `JDTLS_CMD` as it is, else the `jdtls` on the `PATH` or a
/// milestone downloaded once into the cache, started with Lombok.
pub(super) fn jdtls() -> ServerCommand {
    if let Ok(command) = std::env::var("JDTLS_CMD") {
        return ServerCommand::parse(&command);
    }
    let lombok = format!("--jvm-arg=-javaagent:{}", download_lombok().display());
    if let Some(found) = on_path("jdtls") {
        let mut command = ServerCommand::parse(&found.to_string_lossy());
        command.arguments.push(lombok);
        return command;
    }
    let launcher = download_jdtls();
    ServerCommand {
        program: "python3".to_owned(),
        arguments: vec![launcher.to_string_lossy().into_owned(), lombok],
    }
}

/// Lombok's jar in `~/.cache/javak-lsp/lombok`, downloaded from Maven
/// Central when it is not there yet. vscode-java starts jdtls with it as
/// a Java agent, so the members Lombok generates (constructors, getters…)
/// exist for jdtls as they do for its users: without it jdtls reports a
/// `@RequiredArgsConstructor` class's final fields as never initialized.
fn download_lombok() -> PathBuf {
    let home = std::env::var("HOME").expect("HOME is set");
    let directory = Path::new(&home)
        .join(".cache/javak-lsp/lombok")
        .join(LOMBOK_VERSION);
    let jar = directory.join("lombok.jar");
    if jar.is_file() {
        return jar;
    }
    std::fs::create_dir_all(&directory).expect("the cache is writable");
    let partial = directory.join("lombok.jar.part");
    let url = format!(
        "https://repo.maven.apache.org/maven2/org/projectlombok/lombok/\
         {LOMBOK_VERSION}/lombok-{LOMBOK_VERSION}.jar"
    );
    run(
        Command::new("curl")
            .args(["-fsSL", "-o"])
            .arg(&partial)
            .arg(url),
        "curl lombok",
    )
    .expect("lombok downloads");
    std::fs::rename(&partial, &jar).expect("the cache is writable");
    jar
}

/// javak-lsp: `JAVAK_LSP_CMD`, else this checkout's release build, else
/// its debug build. `just benchmark` builds the release one first.
pub(super) fn javak() -> ServerCommand {
    if let Ok(command) = std::env::var("JAVAK_LSP_CMD") {
        return ServerCommand::parse(&command);
    }
    let target = Path::new(env!("CARGO_MANIFEST_DIR")).join("target");
    let binary = ["release", "debug"]
        .iter()
        .map(|profile| target.join(profile).join("javak-lsp"))
        .find(|binary| binary.is_file())
        .unwrap_or_else(|| {
            panic!("no javak-lsp binary: run `cargo build --release` or set JAVAK_LSP_CMD")
        });
    ServerCommand::parse(&binary.to_string_lossy())
}

/// The Kotlin LSP: `KOTLIN_LSP_CMD` as it is, else the `kotlin-lsp` on the
/// `PATH`, else the release in the cache, downloaded when it is not there
/// yet. It speaks LSP over `--stdio`.
pub(super) fn kotlin_lsp() -> ServerCommand {
    if let Ok(command) = std::env::var("KOTLIN_LSP_CMD") {
        return ServerCommand::parse(&command);
    }
    let program = on_path("kotlin-lsp").unwrap_or_else(download_kotlin_lsp);
    ServerCommand {
        program: program.to_string_lossy().into_owned(),
        arguments: vec!["--stdio".to_owned()],
    }
}

/// `bin/intellij-server` of the Kotlin LSP in
/// `~/.cache/javak-lsp/kotlin-lsp`, downloaded and unpacked when it is not
/// there yet.
fn download_kotlin_lsp() -> PathBuf {
    let home = std::env::var("HOME").expect("HOME is set");
    let directory = Path::new(&home)
        .join(".cache/javak-lsp/kotlin-lsp")
        .join(KOTLIN_LSP_VERSION);
    let launcher = directory
        .join(format!("kotlin-server-{KOTLIN_LSP_VERSION}"))
        .join("bin/intellij-server");
    if launcher.is_file() {
        return launcher;
    }
    std::fs::create_dir_all(&directory).expect("the cache is writable");
    let tarball = directory.join("kotlin-lsp.tar.gz");
    eprintln!("downloading the Kotlin LSP {KOTLIN_LSP_VERSION}");
    run(
        Command::new("curl")
            .args(["-fsSL", "-o"])
            .arg(&tarball)
            .arg(format!(
                "https://download.jetbrains.com/language-server/kotlin-server/\
                 {KOTLIN_LSP_VERSION}/kotlin-server-{KOTLIN_LSP_VERSION}.tar.gz"
            )),
        "curl kotlin-lsp",
    )
    .expect("the Kotlin LSP downloads");
    run(
        Command::new("tar")
            .arg("-xzf")
            .arg(&tarball)
            .arg("-C")
            .arg(&directory),
        "tar",
    )
    .expect("the Kotlin LSP unpacks");
    let _ = std::fs::remove_file(&tarball);
    assert!(
        launcher.is_file(),
        "{} is in the archive",
        launcher.display()
    );
    make_executable(&launcher);
    launcher
}

fn on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
}

/// The launcher of the jdtls milestone in `~/.cache/javak-lsp/jdtls`,
/// downloaded and unpacked when it is not there yet.
fn download_jdtls() -> PathBuf {
    let home = std::env::var("HOME").expect("HOME is set");
    let directory = Path::new(&home)
        .join(".cache/javak-lsp/jdtls")
        .join(JDTLS_VERSION);
    let launcher = directory.join("bin/jdtls");
    if launcher.is_file() {
        return launcher;
    }
    let base = format!("https://download.eclipse.org/jdtls/milestones/{JDTLS_VERSION}");
    let latest = Command::new("curl")
        .args(["-fsSL", &format!("{base}/latest.txt")])
        .output()
        .expect("curl runs");
    assert!(
        latest.status.success(),
        "jdtls {JDTLS_VERSION}: latest.txt not found"
    );
    let archive = String::from_utf8_lossy(&latest.stdout).trim().to_owned();
    std::fs::create_dir_all(&directory).expect("the cache is writable");
    eprintln!("downloading jdtls {JDTLS_VERSION} ({archive})");
    let tarball = directory.join("jdtls.tar.gz");
    run(
        Command::new("curl")
            .args(["-fsSL", "-o"])
            .arg(&tarball)
            .arg(format!("{base}/{archive}")),
        "curl jdtls",
    )
    .expect("jdtls downloads");
    run(
        Command::new("tar")
            .arg("-xzf")
            .arg(&tarball)
            .arg("-C")
            .arg(&directory),
        "tar",
    )
    .expect("jdtls unpacks");
    let _ = std::fs::remove_file(&tarball);
    assert!(
        launcher.is_file(),
        "{} is in the archive",
        launcher.display()
    );
    launcher
}

/// Runs `command`, printing each line it writes as `[what] line`, so a
/// long download is seen to be moving. The last lines are kept for the
/// error when it fails.
fn run_logged(command: &mut Command, what: &str) -> Result<(), String> {
    use std::io::BufRead;
    use std::sync::{Arc, Mutex};
    let mut child = command
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|error| format!("{what} does not start: {error}"))?;
    let tail = Arc::new(Mutex::new(std::collections::VecDeque::new()));
    let readers: Vec<_> = [
        child
            .stdout
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn std::io::Read + Send>),
        child
            .stderr
            .take()
            .map(|pipe| Box::new(pipe) as Box<dyn std::io::Read + Send>),
    ]
    .into_iter()
    .flatten()
    .map(|pipe| {
        let tail = Arc::clone(&tail);
        let what = what.to_owned();
        std::thread::spawn(move || {
            for line in std::io::BufReader::new(pipe).lines().map_while(Result::ok) {
                eprintln!("    [{what}] {line}");
                let mut tail = tail.lock().expect("the tail is not poisoned");
                if tail.len() == 20 {
                    tail.pop_front();
                }
                tail.push_back(line);
            }
        })
    })
    .collect();
    let deadline = std::time::Instant::now() + FETCH_TIMEOUT;
    let status = loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|error| format!("{what} is lost: {error}"))?
        {
            break status;
        }
        if std::time::Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            for reader in readers {
                let _ = reader.join();
            }
            return Err(format!(
                "{what} stopped after {}s without finishing",
                FETCH_TIMEOUT.as_secs()
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    };
    for reader in readers {
        let _ = reader.join();
    }
    if status.success() {
        return Ok(());
    }
    let tail = tail.lock().expect("the tail is not poisoned");
    Err(format!(
        "{what} failed ({status}):\n{}",
        tail.iter().cloned().collect::<Vec<_>>().join("\n")
    ))
}

/// Runs `command`, its output kept back unless it fails.
fn run(command: &mut Command, what: &str) -> Result<(), String> {
    let output = command
        .output()
        .map_err(|error| format!("{what} does not start: {error}"))?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let tail: Vec<&str> = stderr.lines().chain(stdout.lines()).collect();
    let tail = tail[tail.len().saturating_sub(20)..].join("\n");
    Err(format!("{what} failed ({}):\n{tail}", output.status))
}
