//! Dependency sync: ask the project's own build tool which libraries it
//! depends on, and have it download them — sources included.
//!
//! javak-lsp otherwise only sees what happens to be in `~/.gradle/caches`:
//! every cached version of everything, and no `-sources.jar` unless an IDE
//! once asked for it. Like jdtls (Buildship/m2e) and IntelliJ, this runs
//! the real build tool instead:
//!
//! - **Gradle** — an init script ([`gradle`]) resolves every project's
//!   compile/runtime classpath and requests each module's sources jar, which
//!   downloads it into the Gradle cache.
//! - **Maven** — `maven-dependency-plugin`'s `sources` + `list` goals
//!   ([`maven`]) download into the local repository and list the paths.
//!
//! The result is a [`DependencyManifest`] cached per workspace, keyed by a
//! fingerprint of the build files, so an unchanged project never re-runs the
//! build tool. The JAR pipeline indexes the manifest's jars and sources jars
//! (`index_sources_jars`, `index_compiled_jars_phase`); the backend's
//! watcher (`backend::dependency_watcher`) re-syncs when build files change.

pub(crate) mod binary_jars;
pub(crate) mod class_view;
pub(crate) mod decompile;
pub(crate) mod gradle;
pub(crate) mod kotlin_stubs;
pub(crate) mod maven;
pub(crate) mod platform;
pub(crate) mod problems;
pub(crate) mod stubs;

pub(crate) use problems::SyncProblems;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Bumped whenever the way dependencies are resolved changes, so manifests
/// written by an older javak-lsp are re-synced instead of trusted.
pub(crate) const MANIFEST_FORMAT: u32 = 6;

/// A build-tool run that takes longer than this is killed; the sync counts
/// as failed and is retried only after the build files change.
pub(super) const SYNC_TIMEOUT: Duration = Duration::from_secs(15 * 60);

/// How long a manifest with failed sources downloads is trusted before the
/// sync runs again the first time. Each retry that fails again doubles it,
/// up to [`MAX_INCOMPLETE_RETRY_AFTER`]: offline, or behind a repository
/// that keeps refusing, the build tool (a JVM) is not started every ten
/// minutes all day.
const INCOMPLETE_RETRY_AFTER: Duration = Duration::from_secs(10 * 60);
const MAX_INCOMPLETE_RETRY_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// Directory names never searched for build files: build output, VCS and
/// tool caches.
const SKIPPED_DIRECTORIES: &[&str] = &[
    ".git",
    ".gradle",
    ".idea",
    ".kotlin",
    "build",
    "target",
    "out",
    "node_modules",
];

/// Build files deeper than this below the root are not fingerprinted.
const MAX_BUILD_FILE_DEPTH: usize = 6;

/// Whether the server syncs dependencies on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SyncMode {
    /// Sync in the background on startup and whenever build files change.
    #[default]
    Auto,
    /// Never run the build tool; only what is already cached is used.
    Off,
}

impl SyncMode {
    /// `"auto"` / `"off"` (case-insensitive); anything else is `None`.
    pub(crate) fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "auto" => Some(SyncMode::Auto),
            "off" => Some(SyncMode::Off),
            _ => None,
        }
    }
}

/// The build tool that owns the workspace, and the command that runs it —
/// the project's wrapper when it has one, so the project's own tool version
/// is used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum BuildTool {
    Gradle { launcher: PathBuf },
    Maven { launcher: PathBuf },
}

impl BuildTool {
    pub(crate) const GRADLE_NAME: &'static str = "gradle";
    pub(crate) const MAVEN_NAME: &'static str = "maven";

    /// Detect from the files at `root`: Gradle settings/build scripts, else a
    /// `pom.xml`. `None` for anything else (Bazel, plain sources, …).
    pub(crate) fn detect(root: &Path) -> Option<Self> {
        let has_any = |names: &[&str]| names.iter().any(|name| root.join(name).is_file());
        let is_gradle = has_any(&[
            "settings.gradle.kts",
            "settings.gradle",
            "build.gradle.kts",
            "build.gradle",
        ]);
        if is_gradle {
            let launcher = wrapper(root, "gradlew")
                .or_else(|| installed_tool("gradle", &search_dirs(&GRADLE_INSTALL)))
                .or_else(|| installed_tool("gradle", login_shell_path()))
                .unwrap_or_else(|| PathBuf::from("gradle"));
            return Some(BuildTool::Gradle { launcher });
        }
        if has_any(&["pom.xml"]) {
            let launcher = wrapper(root, "mvnw")
                .or_else(|| installed_tool("mvn", &search_dirs(&MAVEN_INSTALL)))
                .or_else(|| installed_tool("mvn", login_shell_path()))
                .unwrap_or_else(|| PathBuf::from("mvn"));
            return Some(BuildTool::Maven { launcher });
        }
        None
    }

    /// What to tell the user when the launcher can't be started at all.
    fn not_found_hint(&self) -> &'static str {
        match self {
            BuildTool::Gradle { .. } => {
                "add the Gradle wrapper (`gradle wrapper`), put `gradle` on the PATH the \
                 editor starts the language server with, or start the editor from a terminal"
            }
            BuildTool::Maven { .. } => {
                "add the Maven wrapper (`mvn wrapper:wrapper`), put `mvn` on the PATH the \
                 editor starts the language server with, or start the editor from a terminal"
            }
        }
    }

    fn name(&self) -> &'static str {
        match self {
            BuildTool::Gradle { .. } => Self::GRADLE_NAME,
            BuildTool::Maven { .. } => Self::MAVEN_NAME,
        }
    }
}

/// `root/<name>` (or `<name>.bat`/`<name>.cmd` on Windows) when present.
fn wrapper(root: &Path, name: &str) -> Option<PathBuf> {
    let file_names: Vec<String> = if cfg!(windows) {
        vec![format!("{name}.bat"), format!("{name}.cmd")]
    } else {
        vec![name.to_owned()]
    };
    file_names
        .into_iter()
        .map(|file_name| root.join(file_name))
        .find(|path| path.is_file())
}

/// Where a build tool is installed when it isn't on the language server's
/// `PATH` — an editor launched from a desktop/Dock often doesn't get the
/// `PATH` a shell profile (`.zshrc`, SDKMAN, Homebrew) sets up.
pub(crate) struct InstallLocations {
    /// Environment variables naming the tool's home (`$VAR/bin`).
    pub(crate) home_variables: &'static [&'static str],
    /// The tool's SDKMAN candidate name (`~/.sdkman/candidates/<name>/current/bin`).
    pub(crate) sdkman_candidate: &'static str,
    /// Tool-specific install directories.
    pub(crate) directories: &'static [&'static str],
}

const MAVEN_INSTALL: InstallLocations = InstallLocations {
    home_variables: &["MAVEN_HOME", "M2_HOME"],
    sdkman_candidate: "maven",
    directories: &["/opt/maven/bin", "/usr/share/maven/bin"],
};

const GRADLE_INSTALL: InstallLocations = InstallLocations {
    home_variables: &["GRADLE_HOME"],
    sdkman_candidate: "gradle",
    directories: &["/opt/gradle/bin"],
};

/// Package-manager bin directories shared by every tool.
const COMMON_BIN_DIRECTORIES: &[&str] = &[
    "/opt/homebrew/bin",
    "/opt/zerobrew/bin",
    "/usr/local/bin",
    "/usr/bin",
    "/snap/bin",
];

/// `PATH` first, then the tool's usual install locations.
pub(crate) fn search_dirs(install: &InstallLocations) -> Vec<PathBuf> {
    let mut directories: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    for variable in install.home_variables {
        if let Some(home) = std::env::var_os(variable) {
            directories.push(PathBuf::from(home).join("bin"));
        }
    }
    if let Some(home) = crate::util::home_dir() {
        directories.push(
            home.join(".sdkman/candidates")
                .join(install.sdkman_candidate)
                .join("current/bin"),
        );
    }
    directories.extend(install.directories.iter().map(PathBuf::from));
    directories.extend(COMMON_BIN_DIRECTORIES.iter().map(PathBuf::from));
    directories
}

/// Marks values in the login shell's output, which may also contain
/// whatever a profile prints (banners, `motd`, version managers' notices).
const SHELL_PATH_MARKER: &str = "__javak_LSP_ENV__";

/// What the user's own login shell sets up (`.zprofile`, `.zshrc`,
/// `.bashrc`, version managers, `zerobrew`/Homebrew shellenv …) — what a
/// terminal sees but an editor launched from a desktop often doesn't pass on.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct LoginShellEnvironment {
    pub(crate) path: Vec<PathBuf>,
    pub(crate) java_home: Option<String>,
}

/// Asked once (only when needed); empty on Windows, without `$SHELL`, or
/// when the shell doesn't answer in time.
pub(crate) fn login_shell_environment() -> &'static LoginShellEnvironment {
    static LOGIN_SHELL: std::sync::OnceLock<LoginShellEnvironment> = std::sync::OnceLock::new();
    LOGIN_SHELL.get_or_init(|| {
        let environment = query_login_shell().unwrap_or_default();
        log::info!(
            "dependency sync: login shell PATH has {} entries, JAVA_HOME {}",
            environment.path.len(),
            environment.java_home.as_deref().unwrap_or("unset")
        );
        environment
    })
}

pub(crate) fn login_shell_path() -> &'static [PathBuf] {
    &login_shell_environment().path
}

fn query_login_shell() -> Option<LoginShellEnvironment> {
    if cfg!(windows) {
        return None;
    }
    let shell = std::env::var_os("SHELL")?;
    let mut command = Command::new(shell);
    // Interactive + login, like a terminal: zsh users commonly set PATH in
    // `.zshrc`, which only interactive shells read.
    command
        .args(["-i", "-l", "-c"])
        .arg(format!(
            "printf '{SHELL_PATH_MARKER}%s{SHELL_PATH_MARKER}%s{SHELL_PATH_MARKER}' \"$PATH\" \"$JAVA_HOME\""
        ))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stdout.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => return None,
        }
    }
    let output = reader.join().ok()?;
    Some(parse_login_shell_output(&output))
}

/// `PATH` and `JAVA_HOME` from between the markers of a login shell's output.
fn parse_login_shell_output(output: &str) -> LoginShellEnvironment {
    let values: Vec<&str> = output.split(SHELL_PATH_MARKER).collect();
    // `banner M path M java_home M trailer` → at least four pieces.
    if values.len() < 4 {
        return LoginShellEnvironment::default();
    }
    let path = std::env::split_paths(values[1])
        .filter(|directory| !directory.as_os_str().is_empty())
        .collect();
    let java_home = Some(values[2].trim().to_owned()).filter(|home| !home.is_empty());
    LoginShellEnvironment { path, java_home }
}

/// The environment a build tool runs with: the server's own `PATH`, then
/// the launcher's directory, then the login shell's `PATH` — so the `java`
/// that `mvn`/`gradle` look for resolves as in a terminal — and the login
/// shell's `JAVA_HOME` when the server has none.
fn apply_build_tool_environment(command: &mut Command, launcher: &Path) {
    let mut path: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect())
        .unwrap_or_default();
    let launcher_directory = launcher
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())
        .map(Path::to_path_buf);
    let shell = login_shell_environment();
    for directory in launcher_directory
        .into_iter()
        .chain(shell.path.iter().cloned())
    {
        if !path.contains(&directory) {
            path.push(directory);
        }
    }
    if let Ok(joined) = std::env::join_paths(&path) {
        command.env("PATH", joined);
    }
    if std::env::var_os("JAVA_HOME").is_none()
        && let Some(java_home) = &shell.java_home
    {
        command.env("JAVA_HOME", java_home);
    }
}

/// The first executable called `name` (`name.cmd`/`.bat`/`.exe` on
/// Windows) in `directories`.
pub(crate) fn installed_tool(name: &str, directories: &[PathBuf]) -> Option<PathBuf> {
    let file_names: Vec<String> = if cfg!(windows) {
        ["cmd", "bat", "exe"]
            .iter()
            .map(|extension| format!("{name}.{extension}"))
            .collect()
    } else {
        vec![name.to_owned()]
    };
    directories
        .iter()
        .flat_map(|directory| {
            file_names
                .iter()
                .map(move |file_name| directory.join(file_name))
        })
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// A command running `launcher`. A Unix wrapper script runs through `sh`, so
/// a checkout that lost the executable bit still works.
pub(super) fn launch(launcher: &Path) -> Command {
    let is_wrapper_script = !cfg!(windows) && launcher.is_file();
    let mut command = if is_wrapper_script {
        let mut command = Command::new("sh");
        command.arg(launcher);
        command
    } else {
        Command::new(launcher)
    };
    apply_build_tool_environment(&mut command, launcher);
    command
}

/// One resolved library: its compiled jar and, when the repository has one,
/// its sources jar. Paths point into the build tool's own cache.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ResolvedDependency {
    /// `group:artifact:version`.
    pub(crate) coordinate: String,
    pub(crate) jar: Option<PathBuf>,
    pub(crate) sources: Option<PathBuf>,
    /// The classes no sources jar has — all of them for a library that
    /// publishes none, the packages its sources jar lacks for another —
    /// decompiled into a cached sources jar (see [`decompile`]).
    #[serde(default)]
    pub(crate) decompiled: Option<PathBuf>,
    /// The directories of the modules whose main compile classpath does not
    /// have this library (a test classpath, a runtime classpath or another
    /// module has it): a file of their main source set does not see it
    /// (Gradle only).
    #[serde(default)]
    pub(crate) test_only_in: Vec<PathBuf>,
}

/// A build tool's answer: the dependencies, and whether some sources jar
/// failed to download for a transient reason.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub(crate) dependencies: Vec<ResolvedDependency>,
    pub(crate) incomplete_sources: bool,
    /// The decompiler jar, when the build tool resolved it in the same run.
    pub(crate) decompiler: Option<PathBuf>,
    /// Where each project keeps its sources, as Gradle says; Maven's
    /// modules are read from their `pom.xml` instead.
    pub(crate) modules: Vec<ReportedModule>,
    /// What could not be resolved; everything in `dependencies` still is.
    pub(crate) problems: SyncProblems,
}

/// One project of a build and the directories its sources are compiled
/// from, as the build tool reports them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ReportedModule {
    pub(crate) dir: PathBuf,
    /// The directories Java is compiled from (Kotlin too).
    #[serde(default)]
    pub(crate) java: Vec<PathBuf>,
    /// The directories only Kotlin is compiled from, or both.
    #[serde(default)]
    pub(crate) kotlin: Vec<PathBuf>,
    #[serde(default, rename = "javaLevel")]
    pub(crate) java_level: Option<String>,
}

/// What the last successful sync resolved, and for which build files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DependencyManifest {
    pub(crate) format: u32,
    pub(crate) fingerprint: String,
    pub(crate) build_tool: String,
    pub(crate) dependencies: Vec<ResolvedDependency>,
    /// Some sources jar failed to download for a transient reason (network,
    /// rate limiting): re-sync after [`INCOMPLETE_RETRY_AFTER`] even though
    /// the build files are unchanged.
    #[serde(default)]
    pub(crate) incomplete_sources: bool,
    /// Seconds since the Unix epoch when the manifest was written.
    #[serde(default)]
    pub(crate) saved_at: u64,
    /// The projects the build tool reported, with their source roots.
    #[serde(default)]
    pub(crate) modules: Vec<ReportedModule>,
    /// How many syncs in a row of these build files left sources missing
    /// for a transient reason, the one that wrote this manifest included
    /// less one: what the wait before the next retry doubles with.
    #[serde(default)]
    pub(crate) sources_retries: u32,
    /// The dependencies the build tool could not resolve: the client is
    /// told about them, and they are asked for again with the retries.
    #[serde(default)]
    pub(crate) problems: SyncProblems,
}

// `covers_whole_classpath` serves a scan of the shared Gradle cache, which
// this server does not do yet; its rules are tested.
#[allow(dead_code)]
impl DependencyManifest {
    /// Compiled jars that still exist on disk.
    pub(crate) fn jars(&self) -> Vec<PathBuf> {
        existing(
            self.dependencies
                .iter()
                .filter_map(|dependency| dependency.jar.clone()),
        )
    }

    /// `(group, artifact, sources jar)` for every dependency whose sources
    /// jar still exists on disk.
    /// A dependency whose sources jar lacks some packages gives both: its
    /// sources jar, then the decompiled rest.
    pub(crate) fn sources_jars_by_artifact(&self) -> Vec<(String, String, PathBuf)> {
        self.dependencies
            .iter()
            .flat_map(|dependency| {
                let mut parts = dependency.coordinate.split(':');
                let group = parts.next().unwrap_or_default().to_owned();
                let artifact = parts.next().unwrap_or_default().to_owned();
                [dependency.sources.clone(), dependency.decompiled.clone()]
                    .into_iter()
                    .flatten()
                    .filter(|path| path.is_file())
                    .map(move |sources| (group.clone(), artifact.clone(), sources))
                    .collect::<Vec<_>>()
            })
            .filter(|(group, artifact, _)| !group.is_empty() && !artifact.is_empty())
            .collect()
    }

    /// Whether this manifest lists every library the project compiles
    /// against, so the shared Gradle cache — which holds every artifact of
    /// every project ever built on this machine — can only add same-named
    /// decoys from unrelated builds.
    ///
    /// True for Maven: `dependency:list` reports each reactor module's
    /// fully-resolved classpath, transitive dependencies included, and a
    /// Maven project's artifacts live in `~/.m2` anyway. False for Gradle,
    /// whose `buildSrc` and plugin classpaths resolve outside the init
    /// script's per-project compile/runtime classpaths, and false when the
    /// resolved jars are gone from disk — replacing the cache scan with an
    /// empty list would index no libraries at all.
    pub(crate) fn covers_whole_classpath(&self) -> bool {
        self.build_tool == BuildTool::MAVEN_NAME && !self.jars().is_empty()
    }

    /// Sources jars that still exist on disk.
    pub(crate) fn sources_jars(&self) -> Vec<PathBuf> {
        existing(
            self.dependencies
                .iter()
                .filter_map(|dependency| dependency.sources.clone()),
        )
    }
}

fn existing(paths: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut found: Vec<PathBuf> = Vec::new();
    for path in paths {
        if path.is_file() && !found.contains(&path) {
            found.push(path);
        }
    }
    found
}

/// How a sync treats libraries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct SyncOptions {
    /// What is done for the classes of libraries that publish no sources
    /// (`indexingOptions.decompileLibraries`).
    pub(crate) decompile: DecompileMode,
}

/// What is read of a library's classes that have no sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum DecompileMode {
    /// As jdtls and IntelliJ: their declarations are read from the class
    /// files (in-process, no JVM) and a class is decompiled when go to
    /// definition opens it. A Kotlin library is decompiled whole, as a
    /// Java view of it would mislead Kotlin callers.
    #[default]
    OnDemand,
    /// Every such class is decompiled once, in the background, so its
    /// bodies are read too (find references inside them).
    Eager,
    /// Nothing: such classes are unknown.
    Off,
}

impl DecompileMode {
    /// `"onDemand"` / `"eager"` / `"off"` (case-insensitive), or a bool:
    /// `true` the default, `false` off.
    pub(crate) fn parse(value: &serde_json::Value) -> Option<Self> {
        if let Some(on) = value.as_bool() {
            return Some(if on {
                DecompileMode::default()
            } else {
                DecompileMode::Off
            });
        }
        match value.as_str()?.to_ascii_lowercase().as_str() {
            "ondemand" | "on-demand" | "lazy" => Some(DecompileMode::OnDemand),
            "eager" | "all" => Some(DecompileMode::Eager),
            "off" | "none" => Some(DecompileMode::Off),
            _ => None,
        }
    }

    pub(crate) fn is_on(self) -> bool {
        self != DecompileMode::Off
    }
}

/// [`build_fingerprint`] plus the options that change what a sync produces,
/// so toggling one re-syncs.
pub(crate) fn sync_fingerprint(root: &Path, options: SyncOptions) -> Option<String> {
    let files = build_fingerprint(root)?;
    // Both modes that decompile resolve the decompiler in the same build
    // tool run; switching between them needs no new run.
    Some(format!("{files}:decompile={}", options.decompile.is_on()))
}

/// What one [`sync`] call did.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SyncOutcome {
    /// The workspace has no Gradle/Maven build.
    NoBuildTool,
    /// The saved manifest already matches the build files. `problems` is
    /// the notification for what it could not resolve, if anything.
    UpToDate { problems: Option<String> },
    /// The build tool ran; a new manifest is saved. `problems` is the
    /// notification for what it could not resolve: `None` when everything
    /// resolved, and when a retry found the same problems as before (the
    /// client was told already).
    Synced {
        dependencies: usize,
        sources: usize,
        decompiled: usize,
        problems: Option<String>,
    },
    /// The build tool failed or couldn't be started; the message says why.
    Failed(String),
}

/// The fingerprint of `root`'s build files, `None` without a Gradle/Maven
/// build. Changes whenever any build script, settings file, version catalog,
/// `gradle.properties`, wrapper version or `pom.xml` changes.
pub(crate) fn build_fingerprint(root: &Path) -> Option<String> {
    let tool = BuildTool::detect(root)?;
    let mut build_files: Vec<PathBuf> = Vec::new();
    collect_build_files(root, 0, &mut build_files);
    build_files.sort();
    let mut hasher = Sha256::new();
    hasher.update(format!(
        "javak-lsp dependency manifest v{MANIFEST_FORMAT}\n"
    ));
    hasher.update(tool.name());
    for path in &build_files {
        let relative = path.strip_prefix(root).unwrap_or(path);
        hasher.update(relative.to_string_lossy().as_bytes());
        hasher.update([0]);
        hasher.update(std::fs::read(path).unwrap_or_default());
        hasher.update([0]);
    }
    Some(format!("{:x}", hasher.finalize()))
}

/// Whether a file name is one whose change can change the dependencies.
pub(crate) fn is_build_file_name(file_name: &str) -> bool {
    matches!(
        file_name,
        "build.gradle"
            | "build.gradle.kts"
            | "settings.gradle"
            | "settings.gradle.kts"
            | "gradle.properties"
            | "gradle-wrapper.properties"
            | "pom.xml"
    ) || file_name.ends_with(".versions.toml")
}

pub(crate) fn declared_java_version(root: &Path) -> Option<String> {
    declared_java_versions(root)
        .into_iter()
        .max_by(|left, right| platform::compare_versions(left, right))
}

/// The lowest level the root build file names: the one its main compilation
/// uses where profiles compile some sources against a higher one.
pub(crate) fn declared_lowest_java_version(root: &Path) -> Option<String> {
    declared_java_versions(root)
        .into_iter()
        .min_by(|left, right| platform::compare_versions(left, right))
}

fn declared_java_versions(root: &Path) -> Vec<String> {
    let Some(text) = ["pom.xml", "build.gradle.kts", "build.gradle"]
        .iter()
        .find_map(|name| std::fs::read_to_string(root.join(name)).ok())
    else {
        return Vec::new();
    };
    // Maven keeps its levels in `<properties>` *and* inside each
    // `maven-compiler-plugin` execution (jsoup: `<release>8</release>`,
    // `<release>11</release>`); Gradle in a toolchain or compatibility.
    const TAGS: &[&str] = &["release", "source", "target"];
    const KEYS: &[&str] = &[
        "maven.compiler.release",
        "maven.compiler.source",
        "maven.compiler.target",
        "java.version",
        "JavaLanguageVersion.of",
        "sourceCompatibility",
        "targetCompatibility",
        "jvmTarget",
    ];
    // ponytail: the root build file only, and the highest level in it — the
    // level whose language features the whole project may use. Parse per
    // module and per source root when answers become module-specific.
    let tags = TAGS
        .iter()
        .flat_map(|tag| xml_values(&text, tag))
        .filter_map(|value| java_level(&value));
    KEYS.iter()
        .filter_map(|key| version_after(&text, key).as_deref().and_then(java_level))
        .chain(tags)
        .collect()
}

/// The text of every `<tag>…</tag>` of `text`.
fn xml_values(text: &str, tag: &str) -> Vec<String> {
    text.split(&format!("<{tag}>"))
        .skip(1)
        .filter_map(|rest| rest.split_once(&format!("</{tag}>")))
        .map(|(value, _)| value.trim().to_owned())
        .collect()
}

/// A Java level as the number it names: `1.8` and `8` are both `8`;
/// anything that isn't a level (a path, a property reference) is `None`.
fn java_level(value: &str) -> Option<String> {
    let level = value.strip_prefix("1.").unwrap_or(value);
    (!level.is_empty() && level.chars().all(|character| character.is_ascii_digit()))
        .then(|| level.to_owned())
}

/// The `1.8`/`17`-shaped number following `key` on the same line.
fn version_after(text: &str, key: &str) -> Option<String> {
    let rest = text.split_once(key)?.1;
    let start = rest.find(|character: char| character.is_ascii_digit())?;
    if rest[..start].contains('\n') {
        return None;
    }
    let number: String = rest[start..]
        .chars()
        .take_while(|character| character.is_ascii_digit() || *character == '.')
        .collect();
    Some(number.trim_end_matches('.').to_owned())
}

/// Where the build is run for a workspace `root`: `root` itself, or, when
/// it has no build file but exactly one folder directly below it does (a
/// repository keeping its backend in `eladmin/` beside a `web/` front end),
/// that folder. jdtls finds such a nested project too; with several, the
/// root stays, as no single one is the project.
pub(crate) fn build_root(root: &Path) -> PathBuf {
    if BuildTool::detect(root).is_some() {
        return root.to_path_buf();
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return root.to_path_buf();
    };
    let mut nested = entries.flatten().filter_map(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let is_directory = entry.file_type().ok()?.is_dir();
        let skipped = name.starts_with('.') || SKIPPED_DIRECTORIES.contains(&name.as_ref());
        (is_directory && !skipped && BuildTool::detect(&entry.path()).is_some())
            .then(|| entry.path())
    });
    match (nested.next(), nested.next()) {
        (Some(only), None) => only,
        _ => root.to_path_buf(),
    }
}

fn collect_build_files(directory: &Path, depth: usize, found: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if file_type.is_dir() {
            let descend =
                depth < MAX_BUILD_FILE_DEPTH && !SKIPPED_DIRECTORIES.contains(&name.as_ref());
            if descend {
                collect_build_files(&entry.path(), depth + 1, found);
            }
        } else if file_type.is_file() && is_build_file_name(&name) {
            found.push(entry.path());
        }
    }
}

/// Where the manifest for `root` is cached:
/// `~/.cache/javak-lsp/dependencies/<hash of root>.json`.
fn manifest_path(root: &Path) -> PathBuf {
    let mut hasher = Sha256::new();
    hasher.update(root.to_string_lossy().as_bytes());
    let key = format!("{:x}", hasher.finalize());
    dependencies_cache_dir().join(format!("{}.json", &key[..16]))
}

fn dependencies_cache_dir() -> PathBuf {
    crate::util::xdg_cache_base()
        .join("javak-lsp")
        .join("dependencies")
}

/// The last saved manifest for `root`, current or not. A stale manifest is
/// still the best list of the project's libraries until a re-sync finishes.
pub(crate) fn load_manifest(root: &Path) -> Option<DependencyManifest> {
    let text = std::fs::read_to_string(manifest_path(root)).ok()?;
    let manifest: DependencyManifest = serde_json::from_str(&text).ok()?;
    (manifest.format == MANIFEST_FORMAT).then_some(manifest)
}

fn save_manifest(root: &Path, manifest: &DependencyManifest) -> std::io::Result<()> {
    let path = manifest_path(root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let text = serde_json::to_string_pretty(manifest).map_err(std::io::Error::other)?;
    // Write-then-rename so a reader never sees a half-written manifest.
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, &path)
}

/// Whether the saved manifest was made from exactly these build files and
/// isn't due for a retry of failed sources downloads.
pub(crate) fn manifest_matches(root: &Path, fingerprint: &str) -> bool {
    load_manifest(root).is_some_and(|manifest| {
        manifest.fingerprint == fingerprint && !manifest.is_due_for_retry(unix_now())
    })
}

/// Whether the saved manifest for these build files lacks some sources
/// because of a transient download failure, and the back-off has passed.
pub(crate) fn sources_retry_due(root: &Path, fingerprint: &str) -> bool {
    load_manifest(root).is_some_and(|manifest| {
        manifest.fingerprint == fingerprint && manifest.is_due_for_retry(unix_now())
    })
}

/// The shortest wait between two automatic retries of failed sources
/// downloads, also applied when a retry itself fails.
pub(crate) const RETRY_BACK_OFF: Duration = INCOMPLETE_RETRY_AFTER;

/// How long until the saved manifest of these build files is due for a
/// retry of its failed sources downloads; `None` where nothing failed.
pub(crate) fn sources_retry_in(root: &Path, fingerprint: &str) -> Option<Duration> {
    let manifest = load_manifest(root).filter(|manifest| manifest.fingerprint == fingerprint)?;
    manifest.incomplete_sources.then(|| {
        let due = manifest.saved_at + manifest.retry_after().as_secs();
        Duration::from_secs(due.saturating_sub(unix_now()))
    })
}

impl DependencyManifest {
    fn is_due_for_retry(&self, now: u64) -> bool {
        self.incomplete_sources && now >= self.saved_at + self.retry_after().as_secs()
    }

    /// The wait before the next retry: doubled for every retry in a row
    /// that failed again.
    fn retry_after(&self) -> Duration {
        INCOMPLETE_RETRY_AFTER
            .saturating_mul(1 << self.sources_retries.min(16))
            .min(MAX_INCOMPLETE_RETRY_AFTER)
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0)
}

/// Run the build tool when the saved manifest doesn't match the build files
/// (or `force` is set), and save the new manifest. Blocking — call from a
/// blocking task.
pub(crate) fn sync(root: &Path, force: bool, options: SyncOptions) -> SyncOutcome {
    let Some(tool) = BuildTool::detect(root) else {
        return SyncOutcome::NoBuildTool;
    };
    let Some(fingerprint) = sync_fingerprint(root, options) else {
        return SyncOutcome::NoBuildTool;
    };
    if !force && manifest_matches(root, &fingerprint) {
        let problems = load_manifest(root)
            .and_then(|manifest| manifest.problems.message(&manifest.build_tool));
        return SyncOutcome::UpToDate { problems };
    }
    let work_dir = dependencies_cache_dir();
    if let Err(error) = std::fs::create_dir_all(&work_dir) {
        return SyncOutcome::Failed(format!("cannot create {}: {error}", work_dir.display()));
    }
    log::info!("dependency sync: running {tool:?} in {}", root.display());
    let output_file = manifest_path(root).with_extension("output");
    let _ = std::fs::remove_file(&output_file);
    let resolved = match &tool {
        BuildTool::Gradle { launcher } => {
            // Resolve the decompiler in the same run, unless it's cached.
            let decompiler = (options.decompile.is_on()
                && decompile::cached_decompiler().is_none())
            .then_some(decompile::DECOMPILER_COORDINATE);
            gradle::resolve(root, launcher, &work_dir, &output_file, decompiler)
        }
        BuildTool::Maven { launcher } => maven::resolve(root, launcher, &output_file),
    };
    let resolved = resolved.map_err(|failure| match failure {
        BuildToolFailure::NotFound(launcher) => format!(
            "`{launcher}` not found: the project has no wrapper and `{launcher}` is not on the \
             PATH the language server was started with, your login shell's PATH, nor the usual \
             install locations — {}",
            tool.not_found_hint()
        ),
        BuildToolFailure::Failed(message) => message,
    });
    let _ = std::fs::remove_file(&output_file);
    let resolved = match resolved {
        Ok(resolved) => resolved,
        Err(message) => return SyncOutcome::Failed(message),
    };
    // Decompiling waits for `decompile_saved`, after the sources jars are
    // in use; a decompiler Gradle resolved in this run is kept for it.
    if options.decompile.is_on()
        && let Some(resolved_decompiler) = resolved.decompiler.as_deref()
    {
        decompile::remember_decompiler(resolved_decompiler);
    }
    let previous = load_manifest(root).filter(|previous| previous.fingerprint == fingerprint);
    // A dependency that didn't resolve may be a network failure as well as
    // a wrong coordinate: ask again with the sources retries.
    let incomplete = resolved.incomplete_sources || !resolved.problems.is_empty();
    let sources_retries = match &previous {
        Some(previous) if incomplete && previous.incomplete_sources => {
            previous.sources_retries.saturating_add(1)
        }
        _ => 0,
    };
    // Asked for (`force`), the client is told again; an automatic retry
    // only tells what changed.
    let problems = if !force
        && previous
            .as_ref()
            .is_some_and(|previous| previous.problems == resolved.problems)
    {
        None
    } else {
        resolved.problems.message(tool.name())
    };
    let mut dependencies = resolved.dependencies;
    if options.decompile.is_on() {
        // What an earlier sync already decompiled is used right away: a
        // changed build file then re-indexes the libraries once, not twice.
        for dependency in &mut dependencies {
            dependency.decompiled = decompile::already_decompiled(dependency, options.decompile);
        }
    }
    let manifest = DependencyManifest {
        format: MANIFEST_FORMAT,
        fingerprint,
        build_tool: tool.name().to_owned(),
        dependencies,
        incomplete_sources: incomplete,
        saved_at: unix_now(),
        modules: resolved.modules,
        sources_retries,
        problems: resolved.problems,
    };
    if let Err(error) = save_manifest(root, &manifest) {
        return SyncOutcome::Failed(format!("cannot save the dependency manifest: {error}"));
    }
    SyncOutcome::Synced {
        dependencies: manifest.dependencies.len(),
        sources: manifest.sources_jars().len(),
        decompiled: manifest
            .dependencies
            .iter()
            .filter(|dependency| dependency.decompiled.is_some())
            .count(),
        problems,
    }
}

/// Whether some library of the saved manifest has classes no sources jar
/// holds and that are not decompiled yet.
pub(crate) fn decompile_pending(root: &Path, options: SyncOptions) -> bool {
    options.decompile.is_on()
        && load_manifest(root).is_some_and(|manifest| {
            manifest.dependencies.iter().any(|dependency| {
                !decompile::is_done(dependency, options.decompile)
                    && decompile::to_decompile(dependency, options.decompile).is_some()
            })
        })
}

/// Decompiles what [`decompile_pending`] finds and saves the manifest with
/// it. A sync saves the manifest first, so the sources jars are read while
/// this runs: decompiling a few libraries takes minutes the first time.
/// Returns how many libraries have decompiled sources now, and how many of
/// them were decompiled by this call.
pub(crate) fn decompile_saved(
    root: &Path,
    options: SyncOptions,
    tally: Option<&crate::util::Tally>,
) -> Option<(usize, usize)> {
    if !decompile_pending(root, options) {
        return None;
    }
    let mut manifest = load_manifest(root)?;
    let tool = BuildTool::detect(root)?;
    let mut resolved = Resolved {
        dependencies: std::mem::take(&mut manifest.dependencies),
        ..Resolved::default()
    };
    let count = |dependencies: &[ResolvedDependency]| {
        dependencies
            .iter()
            .filter(|dependency| dependency.decompiled.is_some())
            .count()
    };
    let before = count(&resolved.dependencies);
    decompile_libraries_without_sources(root, &tool, &mut resolved, options.decompile, tally);
    manifest.dependencies = resolved.dependencies;
    let decompiled = count(&manifest.dependencies);
    save_manifest(root, &manifest).ok()?;
    Some((decompiled, decompiled.saturating_sub(before)))
}

/// Give the dependencies that have no sources what `mode` gives them (see
/// [`decompile`]). Any missing piece — no decompiler, no `java` — is logged
/// and leaves those libraries without sources. In
/// [`DecompileMode::OnDemand`] the decompiler is still fetched (once), as
/// go to definition into a library uses it.
fn decompile_libraries_without_sources(
    root: &Path,
    tool: &BuildTool,
    resolved: &mut Resolved,
    mode: DecompileMode,
    tally: Option<&crate::util::Tally>,
) {
    let find_decompiler = || -> Result<PathBuf, String> {
        decompile::cached_decompiler()
            .or_else(|| {
                resolved
                    .decompiler
                    .as_deref()
                    .and_then(decompile::remember_decompiler)
            })
            .map(Ok)
            .unwrap_or_else(|| match tool {
                BuildTool::Maven { launcher } => {
                    decompile::fetch_decompiler_with_maven(root, launcher)
                }
                BuildTool::Gradle { .. } => Err(
                    "Gradle couldn't resolve the decompiler from the project's repositories"
                        .to_owned(),
                ),
            })
    };
    let mut fetched: Option<Result<PathBuf, String>> = None;
    let mut dependencies = std::mem::take(&mut resolved.dependencies);
    decompile::decompile_missing_sources(
        &mut dependencies,
        mode,
        || {
            let decompiler = find_decompiler();
            fetched = Some(decompiler.clone());
            let java = decompile::java_executable().ok_or_else(|| "no `java` found".to_owned())?;
            Ok((java, decompiler?))
        },
        tally,
    );
    let has_stubs = dependencies
        .iter()
        .filter_map(|dependency| dependency.decompiled.as_deref())
        .any(decompile::is_stubs_jar);
    resolved.dependencies = dependencies;
    if mode == DecompileMode::OnDemand
        && has_stubs
        && fetched.is_none()
        && let Err(message) = find_decompiler()
    {
        log::warn!(
            "dependency sync: classes of libraries without sources can't be decompiled: {message}"
        );
    }
}

/// Run `command` to completion within [`SYNC_TIMEOUT`]. On failure, the
/// error carries the last lines the tool wrote, which is where Gradle and
/// Maven say what went wrong.
/// Why a build-tool run produced no dependency list.
#[derive(Debug)]
pub(crate) enum BuildToolFailure {
    /// The launcher program doesn't exist (`mvn`/`gradle` not installed or
    /// not on `PATH`).
    NotFound(String),
    /// It started but failed, timed out, or wrote nothing usable.
    Failed(String),
}

impl BuildToolFailure {
    pub(crate) fn message(self) -> String {
        match self {
            BuildToolFailure::NotFound(program) => format!("`{program}` not found"),
            BuildToolFailure::Failed(message) => message,
        }
    }
}

impl From<String> for BuildToolFailure {
    fn from(message: String) -> Self {
        BuildToolFailure::Failed(message)
    }
}

/// Compile the workspace's main and test sources with its own build tool,
/// so a debug launch runs the code as it is now: javak-lsp has no compiler
/// of its own, where jdtls builds incrementally. `Ok(false)` where the
/// workspace has no build tool javak-lsp knows.
pub(crate) fn compile(root: &Path) -> Result<bool, String> {
    let Some(tool) = BuildTool::detect(root) else {
        return Ok(false);
    };
    let (launcher, arguments): (&Path, &[&str]) = match &tool {
        BuildTool::Gradle { launcher } => (
            launcher,
            &["--quiet", "--console=plain", "classes", "testClasses"],
        ),
        BuildTool::Maven { launcher } => (launcher, &["-q", "-B", "test-compile"]),
    };
    let mut command = launch(launcher);
    command.current_dir(root).args(arguments);
    let description = format!("`{} {}`", launcher.display(), arguments.join(" "));
    match run_build_tool(command, &description) {
        Ok(()) => Ok(true),
        Err(BuildToolFailure::NotFound(program)) => {
            Err(format!("{program} not found: {}", tool.not_found_hint()))
        }
        Err(BuildToolFailure::Failed(message)) => Err(message),
    }
}

fn run_build_tool(command: Command, description: &str) -> Result<(), BuildToolFailure> {
    run_tool(command, description, SYNC_TIMEOUT)
}

/// Like [`run_build_tool`], but a run that exits with an error keeps what the
/// tool printed, for callers that recognise specific failures.
fn run_build_tool_raw(command: Command, description: &str) -> Result<(), RunFailure> {
    run_tool_raw(command, description, SYNC_TIMEOUT)
}

/// Why [`run_tool_raw`] produced no success.
#[derive(Debug)]
pub(crate) enum RunFailure {
    /// The tool could not start, timed out, or could not be waited for.
    Other(BuildToolFailure),
    /// The tool ran and exited with an error; `output` is everything it
    /// printed (stdout, then stderr).
    Exited {
        description: String,
        status: String,
        output: String,
    },
}

impl RunFailure {
    /// The tool's raw output, empty where it never ran to completion.
    pub(crate) fn output(&self) -> &str {
        match self {
            RunFailure::Exited { output, .. } => output,
            RunFailure::Other(_) => "",
        }
    }

    /// The failure in the generic form: the last lines the tool wrote.
    pub(crate) fn into_failure(self) -> BuildToolFailure {
        match self {
            RunFailure::Other(failure) => failure,
            RunFailure::Exited {
                description,
                status,
                output,
            } => BuildToolFailure::Failed(format!(
                "{description} exited with {status}:\n{}",
                failure_details(&output)
            )),
        }
    }
}

/// Run `command` to completion within `timeout`, capturing what it prints.
fn run_tool(
    command: Command,
    description: &str,
    timeout: Duration,
) -> Result<(), BuildToolFailure> {
    run_tool_raw(command, description, timeout).map_err(RunFailure::into_failure)
}

fn run_tool_raw(
    mut command: Command,
    description: &str,
    timeout: Duration,
) -> Result<(), RunFailure> {
    // Both streams: Maven reports its `[ERROR]`s on stdout, Gradle and the
    // launcher scripts ("JAVA_HOME is not set") on stderr.
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let program = command.get_program().to_string_lossy().into_owned();
    let other = |failure: BuildToolFailure| RunFailure::Other(failure);
    let mut child = command.spawn().map_err(|error| {
        other(if error.kind() == std::io::ErrorKind::NotFound {
            BuildToolFailure::NotFound(program)
        } else {
            BuildToolFailure::Failed(format!("cannot start {description}: {error}"))
        })
    })?;
    let stdout_reader = read_to_end_in_background(child.stdout.take());
    let stderr_reader = read_to_end_in_background(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(other(BuildToolFailure::Failed(format!(
                    "{description} timed out after {timeout:?}"
                ))));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(error) => {
                return Err(other(BuildToolFailure::Failed(format!(
                    "{description} failed: {error}"
                ))));
            }
        }
    };
    let stdout_text = stdout_reader.join().unwrap_or_default();
    let stderr_text = stderr_reader.join().unwrap_or_default();
    if status.success() {
        return Ok(());
    }
    let output = format!("{stdout_text}\n{stderr_text}");
    // Whatever message is shown to the person, the tool's own words stay
    // available here.
    log::warn!("dependency sync: {description} exited with {status}; full output:\n{output}");
    Err(RunFailure::Exited {
        description: description.to_owned(),
        status: status.to_string(),
        output,
    })
}

/// The output of a short, read-only probe of a build tool (`mvn -v`,
/// `gradle --version`), `None` if it can't run. Used only to explain a
/// failure, never on the success path.
pub(crate) fn probe_tool(launcher: &Path, argument: &str) -> Option<String> {
    let mut command = launch(launcher);
    command
        .arg(argument)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = command.output().ok()?;
    Some(format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

fn read_to_end_in_background(
    stream: Option<impl Read + Send + 'static>,
) -> std::thread::JoinHandle<String> {
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut stream) = stream {
            let _ = stream.read_to_string(&mut text);
        }
        text
    })
}

/// The lines of a failed build-tool run worth showing: its `[ERROR]` /
/// `FAILURE` / `What went wrong` lines when it printed any, otherwise the
/// last lines. JVM banner noise (`Picked up JAVA_TOOL_OPTIONS`) is dropped.
pub(crate) fn failure_details(output: &str) -> String {
    let lines: Vec<&str> = output
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.trim().is_empty() && !line.starts_with("Picked up JAVA_TOOL_OPTIONS"))
        .collect();
    let is_error_line = |line: &str| {
        line.starts_with("[ERROR]")
            || line.starts_with("ERROR:")
            || line.starts_with("Error:")
            || line.contains("JAVA_HOME")
            || line.starts_with("FAILURE:")
            || line.starts_with("> ")
    };
    let error_lines: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|line| is_error_line(line))
        // Maven's trailing "re-run with -e" / help-link boilerplate.
        .filter(|line| {
            let help = [
                "[ERROR] -> [Help",
                "[ERROR] To see the full",
                "[ERROR] Re-run Maven",
                "[ERROR] For more information",
                "[ERROR] [Help",
            ];
            !help.iter().any(|prefix| line.starts_with(prefix)) && *line != "[ERROR]"
        })
        .collect();
    let chosen: &[&str] = if error_lines.is_empty() {
        &lines[lines.len().saturating_sub(12)..]
    } else {
        &error_lines[..error_lines.len().min(12)]
    };
    chosen.join("\n")
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
