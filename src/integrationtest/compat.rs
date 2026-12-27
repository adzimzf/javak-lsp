//! What another language server answers the cases, recorded beside them.
//!
//! The cases say what this crate's server should answer ([`super::cases`]).
//! The same question put to `jdtls` says whether that answer is the one
//! Java tooling agrees on — but a JVM costs more to start than every case
//! costs to run, so this is not a test that runs with the others: it is a
//! recorder, run by hand. Its output is a reference to compare against and
//! is not committed: where the server should answer what jdtls answers,
//! the case's own `//= expected` block is changed to say so.
//!
//! ```text
//! JAVA_HOME=/usr/lib/jvm/java-25-openjdk-amd64 \
//!     JDTLS_CMD=pinned cargo test compat -- --ignored --nocapture
//! KOTLIN_LSP_CMD=pinned cargo test compat -- --ignored --nocapture
//! git diff src/integrationtest/cases
//! ```
//!
//! The servers are the ones `versions.toml` pins: `pinned` downloads them
//! and checks their SHA-256 (another command needs `ALLOW_UNPINNED=1`).
//! jdtls reads the JDK of `JAVA_HOME`, whose source files must be the same
//! bytes as the harness JDK's (checked: a run stops if one differs) and which must have its `lib/src.zip`: without the sources jdtls
//! answers from class files (`arg0` for a parameter name, no Javadoc),
//! which no case should expect. Only the cases read against that version
//! (`//- jdk:`, [`super::fixture`]) are recorded; run again with another
//! `JAVA_HOME` for the others. jdtls itself needs Java 25 to run: for an
//! older `JAVA_HOME`, add `--java-executable=<a Java 25>` to `JDTLS_CMD`.
//!
//! The answer is written into the case file itself, under a `//= jdtls`
//! line below the `//= expected` one:
//!
//! ```text
//! //= expected
//! /com/demo/Greeter.java:2:24  class Greeter { String greet() { return ""; } }
//! //= jdtls
//! /com/demo/Greeter.java:2:24  class Greeter { String greet() { return ""; } }
//! ```
//!
//! So one case is one file, `git diff` is the report (strip the `//= jdtls`
//! blocks again before committing), and the normal suite
//! never sees those blocks: it reads the answer up to the next `//=` line
//! and nothing below it ([`super::cases`]). A run without `JDTLS_CMD`
//! touches none of it.
//!
//! `COMPAT_SKIP_RECORDED=1` records only the cases that hold no block of
//! that server yet, so a new case is filled without asking again the ones
//! already answered (and without a diff on them). Without it every case is
//! asked again and its block replaced.
//!
//! One process serves every case of a language. It is loaded and unloaded
//! per case ([`Session::load`], [`Session::unload`]) instead of restarted,
//! and each case's files sit in a directory of their own, so one case's
//! `com.demo.Main` is never another's.

use std::path::{Path, PathBuf};

use super::cases::{
    Case, RUN_DIRECTORIES, asked_for, case_files, cases_root, has_answer_block, write_answer_block,
};
use super::fixture::{DEFAULT_SOURCE_LEVEL, Fixture, java_pom};
use super::request::Kind;
use super::server::{OpenProgress, Session};

/// The command to run, and the suffix its answers are recorded under.
const SERVERS: &[(&str, &str, &str)] = &[
    ("JDTLS_CMD", "jdtls", "java"),
    ("KOTLIN_LSP_CMD", "kotlinlsp", "kotlin"),
];

/// Records what the server named by its environment variable answers every
/// case of its language.
///
/// Ignored: it starts a JVM and takes minutes. Not a check — nothing here
/// fails because the two servers differ, because that is the thing being
/// looked at. It fails only when the recording itself cannot be made.
#[test]
#[ignore = "starts another language server; run it by hand to record"]
fn compat() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a tokio runtime");
    let mut asked = 0;
    for (variable, suffix, language) in SERVERS {
        if !asked_for(variable) {
            eprintln!("{suffix}: skipped, set {variable} to the command that runs it");
            continue;
        }
        // The pinned download of `versions.toml` (`JDTLS_CMD=pinned`), or
        // another command only with ALLOW_UNPINNED=1.
        let value = std::env::var(variable).expect("asked_for read it");
        let (program, arguments) = match super::pins::command_or_pinned(variable, &value) {
            Some(command) => split_command(&command),
            None => {
                let server = match *language {
                    "kotlin" => super::benchmark::prepare::kotlin_lsp(),
                    _ => super::benchmark::prepare::jdtls(),
                };
                (server.program, server.arguments)
            }
        };
        runtime.block_on(record(program, arguments, suffix, language));
        asked += 1;
    }
    assert!(
        asked > 0,
        "no server was asked: set one of {}",
        SERVERS
            .iter()
            .map(|(variable, _, _)| *variable)
            .collect::<Vec<_>>()
            .join(", ")
    );
}

/// What each server says when it has read the project: jdtls's
/// `ServiceReady`, the Kotlin LSP's own notifications. Waiting for jdtls's
/// word on the Kotlin LSP never ends before [`READY_DEADLINE`].
fn ready_markers(language: &str) -> &'static [(&'static str, std::time::Duration)] {
    match language {
        "kotlin" => super::benchmark::record::KOTLIN_LSP_READY,
        _ => super::benchmark::record::JDTLS_READY,
    }
}

/// Asks `command` every case of `language` and writes each answer to its
/// sidecar.
async fn record(program: String, arguments: Vec<String>, suffix: &str, language: &str) {
    let jdk = recording_jdk();
    let cases: Vec<(PathBuf, Kind)> = cases_of(language)
        .into_iter()
        .filter(|(file, _)| Fixture::parse(&Case::read(file).fixture).jdk == jdk)
        .filter(|(file, _)| !skip_recorded() || !has_answer_block(file, suffix))
        .collect();
    eprintln!("{suffix}: {} cases read against JDK {jdk}", cases.len());
    if cases.is_empty() {
        eprintln!("{suffix}: nothing to record, every case holds an answer already");
        return;
    }
    // A case that declares a source level (`//- source-level: 8`) or a
    // library (`//- library: jackson-core`) needs a project of that kind
    // imported before its first request, so it is asked of a server of its
    // own; every other case shares one.
    let mut disagreements = Vec::new();
    for project in projects(&cases) {
        let group: Vec<(PathBuf, Kind)> = cases
            .iter()
            .filter(|(file, _)| project_of(file) == project)
            .cloned()
            .collect();
        disagreements
            .extend(record_group(&program, &arguments, suffix, language, &project, &group).await);
    }
    eprintln!(
        "\n{suffix}: {} of {} cases answered what the case asks; \
         {} differ:\n\n{}",
        cases.len() - disagreements.len(),
        cases.len(),
        disagreements.len(),
        disagreements.join("\n")
    );
}

/// `COMPAT_SKIP_RECORDED=1`: leave the cases that already hold a block of
/// the server asked.
const SKIP_VARIABLE: &str = "COMPAT_SKIP_RECORDED";

fn skip_recorded() -> bool {
    asked_for(SKIP_VARIABLE)
}

/// What makes a project of its own: the source level and the libraries a
/// case file declares, if any, and the Gradle build a Kotlin case brings.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Project {
    level: Option<String>,
    libraries: Vec<String>,
    /// A Kotlin case with a `settings.gradle(.kts)` at its root: the case
    /// is the whole project, so it is asked of a server of its own.
    gradle: Option<PathBuf>,
}

/// Whether the fixture is a Gradle build of Kotlin sources, which the server
/// has to import from the project root instead of the shared Maven project.
fn brings_gradle_build(fixture: &Fixture) -> bool {
    let named = |name: &str| fixture.files.iter().any(|file| file.path == name);
    (named("settings.gradle") || named("settings.gradle.kts"))
        && fixture.files.iter().any(|file| file.path.ends_with(".kt"))
}

fn project_of(file: &Path) -> Project {
    let fixture = Fixture::parse(&Case::read(file).fixture);
    let gradle = brings_gradle_build(&fixture).then(|| file.to_owned());
    let mut libraries = fixture.libraries;
    libraries.sort();
    Project {
        level: fixture.source_level,
        libraries,
        gradle,
    }
}

/// Every project the cases ask for, each once, the default project first
/// when some case wants it.
fn projects(cases: &[(PathBuf, Kind)]) -> Vec<Project> {
    let mut projects: Vec<Project> = Vec::new();
    for (file, _) in cases {
        let project = project_of(file);
        if !projects.contains(&project) {
            projects.push(project);
        }
    }
    projects.sort();
    projects
}

/// Starts one server in a fresh project (at `level`, or the default one)
/// and records its answer to each of `cases`. Returns the disagreements.
async fn record_group(
    program: &str,
    arguments: &[String],
    suffix: &str,
    language: &str,
    wanted: &Project,
    cases: &[(PathBuf, Kind)],
) -> Vec<String> {
    let project = tempfile::tempdir().expect("a temporary directory");
    let project_root = project.path().to_owned();
    // The pinned jars as a Maven repository the project's pom names; it
    // stays on disk as long as the server reads the project.
    let repository =
        (!wanted.libraries.is_empty()).then(|| super::library::maven_repository(&wanted.libraries));
    // A Gradle case is imported when the server starts, so its files are on
    // disk before that, and its paths are read from the project root.
    let source_root = match &wanted.gradle {
        Some(file) => {
            Fixture::parse(&Case::read(file).fixture).write_to(&project_root);
            project_root.clone()
        }
        None => {
            write_project_marks(
                &project_root,
                language,
                wanted,
                repository.as_ref().map(|dir| dir.path()),
            );
            project_root.join(source_directory(language))
        }
    };
    let mut session = Session::spawn(program, arguments, &project_root, &source_root).await;
    // Until jdtls has indexed the JDK, a completion or a signature of a JDK
    // member answers nothing, and only the first cases of a run would be
    // asked that early. A workspace symbol search waits for every index, as
    // the benchmark's does ([`super::benchmark::record`]).
    let deadline = tokio::time::Instant::now() + READY_DEADLINE;
    session
        .wait_until_ready(
            suffix,
            ready_markers(language),
            OpenProgress::Ignored,
            deadline,
        )
        .await;
    session
        .request_by(
            "workspace/symbol",
            serde_json::json!({"query": "Object"}),
            deadline,
        )
        .await;

    let mut disagreements = Vec::new();
    for (number, (file, kind)) in cases.iter().enumerate() {
        let case = Case::read(file);
        let fixture = Fixture::parse(&case.fixture);
        // A diagnostics case names its files from the project down, source
        // root included, so it decides itself what is under a source root.
        let spells_its_source_root = matches!(kind, Kind::Diagnostics);
        session.place_at(if spells_its_source_root {
            &project_root
        } else {
            &source_root
        });
        session.load(&fixture).await;
        if number == 0 {
            // jdtls's first completion after it starts answers no member of
            // a JDK type, even once it says it is ready: it is asked once
            // for nothing.
            let _ = kind.ask(&mut session, &fixture, case.settles()).await;
        }
        let actual = kind.ask(&mut session, &fixture, case.settles()).await;
        session.unload(&fixture).await;
        if fixture.files.iter().any(|file| file.path == "pom.xml") {
            // The case brought its own build file and took it away again.
            write_project_marks(
                &project_root,
                language,
                wanted,
                repository.as_ref().map(|dir| dir.path()),
            );
        }
        write_answer_block(file, suffix, &actual);
        if let Some(difference) = kind.difference(&case.expected, &actual, &fixture) {
            disagreements.push(format!(
                "{}\n  (- the case asks, + {suffix} answers)\n{difference}",
                file.display()
            ));
        }
        eprintln!(
            "{suffix}: {}/{} {}",
            number + 1,
            cases.len(),
            file.display()
        );
    }

    disagreements
}

/// A `lib/src.zip` smaller than this many entries is not a JDK's own: a
/// full one holds some fifteen thousand files, the harness's cut ones
/// ([`super::server::rebuild_jdk`]) under a hundred.
const FULL_SOURCES: usize = 1000;

/// `JAVA_HOME`, the JDK both servers are asked about, checked to carry the
/// full sources of its classes. jdtls attaches `lib/src.zip` to the JDK it
/// reads and javak-lsp reads only sources; a JDK without it (a JRE, Ubuntu's
/// `openjdk-<major>-jdk` without `openjdk-<major>-source`, whose `src.zip`
/// is a dangling link) or with a cut one makes jdtls answer from class files
/// that javak-lsp never sees, and the difference is no javak-lsp bug, so
/// nothing is recorded or compared until it is fixed. Shared by the
/// recorder and the benchmark.
pub(super) fn java_home_with_sources() -> PathBuf {
    let home = PathBuf::from(std::env::var_os("JAVA_HOME").expect(
        "set JAVA_HOME to the JDK jdtls should read, the build src/integrationtest/jdk was cut from",
    ));
    if let Err(problem) = sources_problem(&home) {
        panic!("{problem}");
    }
    home
}

/// Why `home`'s JDK cannot be compared against jdtls, if it cannot.
pub(super) fn sources_problem(home: &Path) -> Result<(), String> {
    let sources = home.join("lib/src.zip");
    if !sources.is_file() {
        return Err(format!(
            "{} is missing or a dangling link: without the JDK's sources jdtls answers from class \
             files javak-lsp cannot see, so every difference would be reported as a javak-lsp bug. \
             Install the source package of this JDK (Ubuntu: `apt-get install openjdk-<major>-source`, \
             then check `ls -L {}`) or point JAVA_HOME at a JDK that ships `lib/src.zip`",
            sources.display(),
            sources.display()
        ));
    }
    let entries = std::fs::File::open(&sources)
        .ok()
        .and_then(|file| zip::ZipArchive::new(file).ok())
        .map_or(0, |archive| archive.len());
    if entries < FULL_SOURCES {
        return Err(format!(
            "{} holds {entries} files: a JDK's own src.zip has some fifteen thousand. A cut one \
             (like the harness's, `rebuild_jdk`) leaves types out that jdtls then reads from class \
             files, and the difference is no javak-lsp bug. Use a JDK with its full sources",
            sources.display()
        ));
    }
    Ok(())
}

/// The major version of `JAVA_HOME`'s JDK, the one jdtls reads. It must
/// carry its sources and match the harness's JDK of that version, or the
/// two servers would be asked about different JDKs.
fn recording_jdk() -> String {
    let home = java_home_with_sources();
    let release = std::fs::read_to_string(home.join("release")).unwrap_or_default();
    let major = super::server::jdk_major(&release)
        .unwrap_or_else(|| panic!("{}/release names no JAVA_VERSION", home.display()));
    let harness = std::fs::read_to_string(super::server::jdk_home(&major).join("release"))
        .unwrap_or_default();
    let version = |release: &str| {
        release
            .lines()
            .find(|line| line.starts_with("JAVA_RUNTIME_VERSION="))
            .map(str::to_owned)
    };
    if !super::pins::unpinned_allowed()
        && let Some(problem) = super::pins::jdk_problem(&home, &super::server::jdk_home(&major))
    {
        panic!("{problem}");
    }
    if version(&release) != version(&harness) {
        eprintln!(
            "note: JAVA_HOME is {:?}, the harness's JDK {major} is {:?}",
            version(&release),
            version(&harness)
        );
    }
    major
}

/// How long jdtls may take to say it is ready and to index the JDK.
const READY_DEADLINE: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// Where a fixture's files go inside the project: a source root the server
/// reads packages from, rather than the project directory itself.
fn source_directory(language: &str) -> &'static str {
    match language {
        "kotlin" => "src/main/kotlin",
        _ => "src/main/java",
    }
}

/// Narrows what is recorded to the cases whose path contains this, so a
/// handshake can be tried on one directory before minutes are spent on
/// every case: `COMPAT_ONLY=hover`, or several, `COMPAT_ONLY=hover,rename`.
const ONLY_VARIABLE: &str = "COMPAT_ONLY";

/// Every case of `language`, with the request its directory asks.
fn cases_of(language: &str) -> Vec<(PathBuf, Kind)> {
    let only = std::env::var(ONLY_VARIABLE).unwrap_or_default();
    let mut cases = Vec::new();
    for (case_language, request, kind) in RUN_DIRECTORIES {
        // An interop case asked from a Kotlin file is a question for the
        // Kotlin LSP too: it reads the Java files of the fixture itself.
        let interop = language == "kotlin" && *case_language == "interop";
        if *case_language != language && !interop {
            continue;
        }
        for file in case_files(&cases_root().join(case_language).join(request)) {
            let path = file.to_string_lossy();
            if !only.split(',').any(|part| path.contains(part)) {
                continue;
            }
            if interop
                && !Fixture::parse(&Case::read(&file).fixture)
                    .cursor
                    .path
                    .ends_with(".kt")
            {
                continue;
            }
            cases.push((file, *kind));
        }
    }
    assert!(!cases.is_empty(), "no {language} case matches {only:?}");
    cases
}

/// What makes the temporary directory a project the server will open: a
/// build file naming one source root, so every case's package resolves the
/// same way it does in [`super::server`].
fn write_project_marks(root: &Path, language: &str, project: &Project, repository: Option<&Path>) {
    let level = project.level.as_deref();
    std::fs::create_dir_all(root.join(source_directory(language)))
        .expect("the source root is writable");
    let pom = match language {
        // ponytail: the smallest Maven project jdtls recognises. A Gradle or
        // multi-module layout would need a real build file; add one when a
        // case needs a dependency, which none does — a case declares every
        // type it uses.
        "java" => java_project_pom(
            level.unwrap_or(DEFAULT_SOURCE_LEVEL),
            &project.libraries,
            repository,
        ),
        // The Kotlin server reads the source root and the standard library
        // from the build file, as it would in any Maven project.
        "kotlin" => kotlin_pom(&project.libraries, repository),
        other => panic!("no project is described for {other} yet"),
    };
    std::fs::write(root.join("pom.xml"), pom).expect("the build file is writable");
}

/// The Java project's `pom.xml`: the one every case is read in, and the
/// pinned libraries a case names, as [`kotlin_pom`] has them.
fn java_project_pom(level: &str, libraries: &[String], repository: Option<&Path>) -> String {
    let (repositories, dependencies) = super::library::pom_parts(libraries, repository);
    let pom = java_pom(level);
    if dependencies.is_empty() {
        return pom;
    }
    pom.replace(
        "</project>",
        &format!("{repositories}  <dependencies>\n{dependencies}  </dependencies>\n</project>"),
    )
}

/// The Kotlin project's `pom.xml`: the stdlib, and the pinned libraries a
/// case names ([`super::library`]), found in the local repository
/// `repository` holds them in.
fn kotlin_pom(libraries: &[String], repository: Option<&Path>) -> String {
    let (repositories, dependencies) = super::library::pom_parts(libraries, repository);
    KOTLIN_POM
        .replace(
            "  <dependencies>\n",
            &format!("{repositories}  <dependencies>\n"),
        )
        .replace(
            "  </dependencies>\n",
            &format!("{dependencies}  </dependencies>\n"),
        )
}

const KOTLIN_POM: &str = r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>javak.lsp</groupId>
  <artifactId>compat</artifactId>
  <version>1</version>
  <properties>
    <kotlin.version>2.2.20</kotlin.version>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
  <dependencies>
    <dependency>
      <groupId>org.jetbrains.kotlin</groupId>
      <artifactId>kotlin-stdlib</artifactId>
      <version>${kotlin.version}</version>
    </dependency>
  </dependencies>
  <build>
    <sourceDirectory>src/main/kotlin</sourceDirectory>
    <plugins>
      <plugin>
        <groupId>org.jetbrains.kotlin</groupId>
        <artifactId>kotlin-maven-plugin</artifactId>
        <version>${kotlin.version}</version>
      </plugin>
    </plugins>
  </build>
</project>
"#;

#[test]
fn a_declared_source_level_or_library_is_a_session_of_its_own() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let write = |name: &str, text: &str| {
        let file = directory.path().join(name);
        std::fs::write(&file, text).expect("a case is writable");
        (file, Kind::Hover)
    };
    let cases = vec![
        write("plain.case", "//- /A.java\nclass A$0 {}\n//= expected\n"),
        write(
            "eight.case",
            "//- source-level: 8\n//- /A.java\nclass A$0 {}\n//= expected\n",
        ),
        write(
            "eight_again.case",
            "//- source-level: 8\n//- /A.java\nclass A$0 {}\n//= expected\n",
        ),
        write(
            "jackson.case",
            "//- library: jackson-databind\n//- library: jackson-core\n//- /A.kt\nclass A$0\n//= expected\n",
        ),
        write(
            "jackson_again.case",
            "//- library: jackson-core\n//- library: jackson-databind\n//- /A.kt\nclass A$0\n//= expected\n",
        ),
    ];
    let eight = Project {
        level: Some("8".to_owned()),
        libraries: Vec::new(),
        gradle: None,
    };
    let jackson = Project {
        level: None,
        libraries: vec!["jackson-core".to_owned(), "jackson-databind".to_owned()],
        gradle: None,
    };
    assert_eq!(
        projects(&cases),
        vec![Project::default(), jackson.clone(), eight.clone()]
    );
    assert_eq!(project_of(&cases[1].0), eight);
    assert_eq!(project_of(&cases[3].0), jackson);
}

#[test]
fn a_kotlin_case_with_a_gradle_build_is_a_project_of_its_own() {
    let gradle = |sources: &str| {
        brings_gradle_build(&Fixture::parse(&format!(
            "//- /settings.gradle.kts (not open)\n{sources}"
        )))
    };
    assert!(gradle("//- /a/A.kt\nclass A$0\n"));
    assert!(!gradle("//- /a/A.java\nclass A$0 {}\n"), "jdtls is not asked so");
    assert!(!brings_gradle_build(&Fixture::parse("//- /A.kt\nclass A$0\n")));
}

#[test]
fn the_kotlin_pom_names_the_libraries_a_case_asks_for() {
    let names = vec!["jackson-databind".to_owned()];
    let pom = kotlin_pom(&names, Some(Path::new("/tmp/repo")));
    assert!(pom.contains("<artifactId>jackson-databind</artifactId>"));
    assert!(pom.contains("<url>file:///tmp/repo</url>"));
    assert!(
        pom.contains("<artifactId>kotlin-stdlib</artifactId>"),
        "the stdlib stays"
    );
    assert_eq!(
        kotlin_pom(&[], None),
        KOTLIN_POM,
        "no library, the pom every case shares"
    );
}

#[test]
fn the_java_pom_names_the_libraries_a_case_asks_for() {
    let names = vec!["jackson-databind".to_owned()];
    let pom = java_project_pom("21", &names, Some(Path::new("/tmp/repo")));
    assert!(pom.contains("<artifactId>jackson-databind</artifactId>"));
    assert!(pom.contains("<url>file:///tmp/repo</url>"));
    assert_eq!(
        java_project_pom("21", &[], None),
        java_pom("21"),
        "no library, the pom every case shares"
    );
}

/// `cargo test compat -- --ignored` passes the command as one string, so a
/// program with arguments (`java -jar …`) is split on spaces.
fn split_command(command: &str) -> (String, Vec<String>) {
    let mut words = command.split_whitespace().map(str::to_owned);
    let program = words.next().expect("a command is not empty");
    (program, words.collect())
}

#[test]
fn the_recorded_project_is_named_as_the_harness_workspace() {
    let name = format!("<artifactId>{}</artifactId>", super::server::PROJECT_NAME);
    assert!(
        java_pom(DEFAULT_SOURCE_LEVEL).contains(&name) && kotlin_pom(&[], None).contains(&name)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jdk_with_sources(entries: usize) -> tempfile::TempDir {
        let home = tempfile::tempdir().expect("a temporary directory");
        std::fs::create_dir_all(home.path().join("lib")).expect("lib is writable");
        let mut writer = zip::ZipWriter::new(
            std::fs::File::create(home.path().join("lib/src.zip")).expect("the zip is writable"),
        );
        for number in 0..entries {
            writer
                .start_file(
                    format!("java.base/java/lang/T{number}.java"),
                    zip::write::SimpleFileOptions::default(),
                )
                .expect("an entry starts");
        }
        writer.finish().expect("the zip is finished");
        home
    }

    #[test]
    fn a_jdk_without_sources_is_refused() {
        let home = tempfile::tempdir().expect("a temporary directory");
        let problem = sources_problem(home.path()).unwrap_err();
        assert!(problem.contains("missing or a dangling link"), "{problem}");
    }

    #[test]
    fn a_dangling_src_zip_link_is_refused() {
        let home = tempfile::tempdir().expect("a temporary directory");
        std::fs::create_dir_all(home.path().join("lib")).expect("lib is writable");
        std::os::unix::fs::symlink(
            "/nonexistent/openjdk-source/src.zip",
            home.path().join("lib/src.zip"),
        )
        .expect("a link is made");
        let problem = sources_problem(home.path()).unwrap_err();
        assert!(problem.contains("missing or a dangling link"), "{problem}");
    }

    #[test]
    fn a_cut_src_zip_is_refused() {
        let home = jdk_with_sources(FULL_SOURCES - 1);
        let problem = sources_problem(home.path()).unwrap_err();
        assert!(problem.contains("holds 999 files"), "{problem}");
    }

    #[test]
    fn a_full_src_zip_is_accepted() {
        let home = jdk_with_sources(FULL_SOURCES);
        assert_eq!(sources_problem(home.path()), Ok(()));
    }
}
