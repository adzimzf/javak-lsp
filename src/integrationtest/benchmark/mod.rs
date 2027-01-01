//! javak-lsp against jdtls (Java) and the Kotlin LSP (Kotlin) on real
//! projects.
//!
//! The cases ([`super::cases`]) pin one rule each on a few lines of code;
//! this asks both servers the same questions about whole projects, cloned
//! from GitHub ([`catalog`]), and shows where their answers differ. The
//! other server is the one javak-lsp is meant to replace for the project's
//! language: jdtls for a Java project, the Kotlin LSP for a Kotlin one
//! (jdtls does not read Kotlin). For each project:
//!
//! 1. it is cloned one commit deep into a temporary directory, and its
//!    build tool (Maven or Gradle) fetches its libraries;
//! 2. the questions are chosen from its code ([`probe`]): navigation,
//!    hover, references, rename, hierarchies, outline, folding, tokens,
//!    formatting… and completion and diagnostics after an edit;
//! 3. jdtls imports a copy of it and answers them; the questions and the
//!    answers are recorded ([`record`]) in `target/jdtls-compat/<project>`;
//! 4. javak-lsp answers the same questions about another, clean, copy;
//!    An answer is written down exactly as the integration cases write
//!    theirs (`Kind::written`): the server's own JSON on one line, a
//!    completion's items resolved, the project's directory masked. Nothing
//!    is summarised, and the answers are compared by the cases' rules
//!    (`Kind::difference_in`): diagnostics as a set, a completion as an
//!    editor uses it, everything else as it was sent;
//! 5. the answers are compared and only the ones that differ are shown
//!    ([`report`]), in the terminal, in `target/jdtls-compat/report.md`, and
//!    — asked for in CI — as a comment on the branch's pull request, which
//!    a later run updates.
//!
//! The report also says how long each server took ([`latency`]):
//!
//! - The startup of each server and project, from the start of the process
//!   until the server is done: until its last message before the quiet that
//!   the harness waits for. Any message counts, because a server that still
//!   talks is still at work. The time until its last ready message is shown
//!   beside it ("says ready"): jdtls says that it is ready and then still
//!   builds the project. The quiet is in neither time. What the first
//!   `workspace/symbol` after the quiet waited for the index is shown too.
//!   Caches outside the project's copy are not cleared, so a startup can be
//!   warm.
//! - javak-lsp is not done while a `$/progress` of it is open, because a
//!   long dependency sync says nothing else. If it is not ready before the
//!   deadline (15 minutes), it is asked anyway. The report then says
//!   "(not ready)" and warns that its results there are not normal results.
//! - For each request the median and the p99 of both servers on the same
//!   questions, beside the count of answers that agree. The median is the
//!   middle time, or the mean of the two in the middle. The p99 is the nearest rank, so with
//!   fewer than 100 times it is the slowest one. The recordings keep every
//!   single time. A question that one server failed or that has no time is
//!   left out for both, and counted. What a time covers is written at
//!   `record::latency`: from the request, or from the text for a question
//!   after an edit and for diagnostics, until the answer arrived.
//! - `completionItem/resolve`, per item, in a row of its own.
//! - A `didOpen`, a `didClose` and the `didChange` that takes an edit back
//!   are not questions, but a server that works on one keeps the next
//!   question waiting. After each, the harness asks both servers a request
//!   no server knows and waits for its answer. That time is shown per
//!   message and is not in the next question's. The diagnostics of a file
//!   as it is start at its `didOpen`, so they hold that time too. Work that a
//!   server puts off (jdtls answers at once and reads the text later)
//!   cannot be seen this way and stays in the next question.
//! - "open a file, then definition": how long a user waits who opens a file
//!   and asks for a definition at once. The wait after a `didOpen` takes
//!   this time out of the `definition` row, so it is measured apart
//!   (`record::open_then_define`): from just before the `didOpen` is written
//!   until the answer arrives, with no message between the two. It is done
//!   after all questions, so it changes none of them, with up to 3 of the
//!   definition questions of each file. The file is closed and the server
//!   quiet before each one. The file was open before, so this is a later
//!   open. An answer that failed, found nothing or has no time is left out
//!   for both. The answers are compared and shown, but they are in no other
//!   count, and `JDTLS_COMPAT_STRICT` does not look at them.
//!
//! The harness's own work (the resolves, the masking, the recording and
//! taking an edit back) is in no latency. A run on a busy machine measures
//! the machine. A recording from before these times were measured is not
//! reused, and one without times is shown as not measured.
//!
//! A question jdtls failed on with an internal error (`-32603`: a crash,
//! such as a `NullPointerException` in its search), or did not answer
//! within the patience, has no answer to agree with: it is listed apart and
//! left out of the count. A refusal (`size()
//! is read-only`) is an answer, "nothing", and is compared.
//!
//! A reference answer is a hint, not the truth. The Maintainer can list a
//! question whose reference answer is wrong by the language rule in
//! `known_differences.toml` ([`known`]). Each entry gives the reason and the
//! evidence, and pins both answers by hash. While both hashes match, the
//! report shows the question as `known` with its reason, and it is in no
//! count: not agreed, not different, not in `scores.json`'s `agree` and
//! `total` (the file has a `known` count of its own), and no issue is opened
//! for it. If an answer changes, the entry is stale: the question differs
//! again and the report says so. This is not a strip.
//!
//! It takes minutes and the network, so it runs only when asked:
//!
//! ```text
//! JDTLS_COMPAT=1 cargo test --release --lib integrationtest::benchmark -- --nocapture
//! ```
//!
//! | Variable | Meaning |
//! | --- | --- |
//! | `JDTLS_COMPAT=1` | run at all |
//! | `JAVA_HOME` | one of the JDKs looked at ([`jdk`]); never decides alone |
//! | `JDTLS_COMPAT_JDK`, `JDTLS_COMPAT_JDK_<PROJECT>` | the JDK (a Java major, or a JDK's home) every project, or that one (`JDTLS_COMPAT_JDK_STRIKT`), runs on, instead of the one chosen by [`jdk`]: the newest installed JDK its build tool supports, with its full `lib/src.zip`. A project may also name one in the catalog |
//! | `JDTLS_COMPAT_REPOS=jsoup,javapoet` | only these projects |
//! | `JDTLS_COMPAT_LANGUAGE=kotlin` | only the projects of this language, `java` or `kotlin` (all by default) |
//! | `JDTLS_COMPAT_PRIORITY=P0,P1` | only the requests of these priorities (`P0` critical: diagnostics, completion, hover, definition; `P1` essential; `P2` advanced); all by default |
//! | `JDTLS_COMPAT_FILES`, `_PLACES`, `_EDITS` | how many files, places of each kind per file, and edits per file are asked about (4, 3, 2) |
//! | `JDTLS_COMPAT_SEED` | random questions from this seed, `random` for a new one (printed); the same seed asks the same questions |
//! | `JDTLS_COMPAT_PATIENCE` | seconds one question waits for an answer (10) |
//! | `JDTLS_COMPAT_REUSE=1` | reuse the reference server's recorded answers and times when the commit and questions are unchanged |
//! | `JDTLS_COMPAT_OUT` | where recordings and the report go (`target/jdtls-compat`) |
//! | `JDTLS_COMPAT_COMMENT=1` | comment on the pull request (CI) |
//! | `JDTLS_COMPAT_ISSUES=1` | open or update one GitHub issue per request of priority `P0` or `P1` that disagrees (CI, scheduled run; [`publish`]) |
//! | `JDTLS_COMPAT_PR` | the pull request to comment on, instead of the branch's |
//! | `JDTLS_COMPAT_STRICT=1` | fail when any answer differs |
//! | `JDTLS_CMD`, `KOTLIN_LSP_CMD`, `JAVAK_LSP_CMD` | the servers (default: `jdtls` on the `PATH` or a downloaded milestone; `kotlin-lsp` on the `PATH` or a downloaded release; `target/release/javak-lsp`) |

mod catalog;
mod jdk;
mod known;
mod latency;
pub(super) mod prepare;
mod probe;
mod publish;
pub(super) mod record;
mod report;

use std::path::{Path, PathBuf};
use std::time::Duration;

use super::cases::asked_for;
use super::server::OpenProgress;
use catalog::{Language, REPOS, Repo};
use probe::{Budget, Priority};
use record::{Recording, Server};
use report::RepoReport;

const RUN_VARIABLE: &str = "JDTLS_COMPAT";

#[test]
fn javak_answers_what_jdtls_answers_on_real_projects() {
    if !asked_for(RUN_VARIABLE) {
        eprintln!(
            "jdtls compat: skipped, set {RUN_VARIABLE}=1 to compare javak-lsp \
             with jdtls on real projects (`just benchmark`)"
        );
        return;
    }
    let selected = selected_repos();
    // The workflow runs one job per language with the same `repos` input: a
    // job asked only for the other language's projects has nothing to do.
    if selected.is_empty() && names_a_project_of_another_language() {
        eprintln!("jdtls compat: skipped, JDTLS_COMPAT_REPOS names no project of this language");
        return;
    }
    assert!(
        !selected.is_empty(),
        "JDTLS_COMPAT_REPOS and JDTLS_COMPAT_LANGUAGE select no project"
    );
    // Before anything is cloned or downloaded: which JDKs there are. Each
    // project gets the newest one its build tool supports, with its sources
    // (without them jdtls answers from class files javak-lsp never sees).
    let installed = jdk::discover(&jdk::Places::of_machine());
    assert!(
        !installed.is_empty(),
        "no JDK found (JAVA_HOME, sdkman, /usr/libexec/java_home, /usr/lib/jvm, ~/.jdks)"
    );
    for found in &installed {
        eprintln!("JDK installed: {} [{}]", found.describe(), found.origin);
    }
    let priorities = priorities();
    eprintln!(
        "priorities: {}",
        priorities
            .iter()
            .map(|priority| priority.label())
            .collect::<Vec<_>>()
            .join(", ")
    );
    let out = output_directory();
    std::fs::create_dir_all(&out).expect("the output directory is writable");
    let javak = prepare::javak();
    eprintln!("javak-lsp: {}", javak.program);
    // Only the servers the selected projects need are looked for, so a Java
    // run downloads no Kotlin LSP and a Kotlin run no jdtls.
    let wants = |language| selected.iter().any(|repo| repo.language == language);
    let jdtls = wants(Language::Java).then(prepare::jdtls);
    let kotlin_lsp = wants(Language::Kotlin).then(prepare::kotlin_lsp);
    for (name, command) in [("jdtls", &jdtls), ("kotlin-lsp", &kotlin_lsp)] {
        if let Some(command) = command {
            eprintln!(
                "{name}: {} {}",
                command.program,
                command.arguments.join(" ")
            );
        }
    }
    let budget = Budget {
        files: number("JDTLS_COMPAT_FILES", 4),
        places: number("JDTLS_COMPAT_PLACES", 3),
        edits: number("JDTLS_COMPAT_EDITS", 2),
        seed: seed(),
    };
    let replay = budget.seed.map(|seed| {
        format!("seed {seed}, replay with `JDTLS_COMPAT_SEED={seed}` (`just benchmark <projects> {seed}`)")
    });
    match &replay {
        Some(replay) => eprintln!("random questions: {replay}"),
        None => eprintln!("evenly spaced questions (set JDTLS_COMPAT_SEED for random ones)"),
    }
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("a tokio runtime");

    // What the report is about when no project can be compared.
    let asked = if wants(Language::Java) {
        "jdtls"
    } else {
        "kotlin-lsp"
    };
    let mut reports = Vec::new();
    let mut failures = Vec::new();
    for repo in selected {
        eprintln!("\n▶ {} ({} {})", repo.name, repo.url, repo.rev);
        let reference = match repo.language {
            Language::Java => reference_server(&jdtls, repo),
            Language::Kotlin => reference_server(&kotlin_lsp, repo),
        };
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            compare_repo(
                &runtime,
                repo,
                reference,
                &javak,
                budget,
                &priorities,
                &out,
                &installed,
            )
        }));
        match outcome {
            Ok(report) => reports.push(report),
            Err(panic) => {
                let message = panic
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
                    .unwrap_or_default();
                eprintln!("✗ {}: {message}", repo.name);
                failures.push(format!("{}: {message}", repo.name));
            }
        }
    }

    report::print(&reports, asked);
    if let Some(replay) = &replay {
        eprintln!("random questions: {replay}");
    }
    let mut body = report::markdown(&reports, budget.seed, asked);
    if !failures.is_empty() {
        body.push_str("\n**Not compared:**\n");
        for failure in &failures {
            body.push_str(&format!(
                "- {}\n",
                failure.lines().next().unwrap_or_default()
            ));
        }
    }
    let report_file = out.join("report.md");
    std::fs::write(&report_file, &body).expect("the report is writable");
    eprintln!("report: {}", report_file.display());
    if asked_for("JDTLS_COMPAT_COMMENT") {
        report::comment_on_pull_request(&report_file, &report::comment_mark(&reports, asked));
    }

    publish::write_scores(&reports, asked, budget.seed, &out);
    if asked_for("JDTLS_COMPAT_ISSUES") {
        publish::file_issues(&reports, asked, budget.seed);
    }

    assert!(
        failures.is_empty(),
        "not compared:\n{}",
        failures.join("\n")
    );
    if asked_for("JDTLS_COMPAT_STRICT") {
        let differing: usize = reports.iter().map(|report| report.differences.len()).sum();
        assert_eq!(differing, 0, "{differing} answers differ from jdtls's");
    }
}

/// The server `repo` is compared with: the one found for its language.
fn reference_server<'a>(
    found: &'a Option<prepare::ServerCommand>,
    repo: &Repo,
) -> &'a prepare::ServerCommand {
    found
        .as_ref()
        .unwrap_or_else(|| panic!("{}: no reference server was prepared", repo.name))
}

// One call site; each argument is a distinct input of the run.
#[allow(clippy::too_many_arguments)]
fn compare_repo(
    runtime: &tokio::runtime::Runtime,
    repo: &Repo,
    reference: &prepare::ServerCommand,
    javak: &prepare::ServerCommand,
    budget: Budget,
    priorities: &[Priority],
    out: &Path,
    installed: &[jdk::Jdk],
) -> RepoReport {
    let work = tempfile::Builder::new()
        .prefix(&format!("jdtls-compat-{}-", repo.name))
        .tempdir()
        .expect("a temporary directory");
    let pristine = work.path().join("pristine");
    let commit = prepare::clone(repo, &pristine);
    eprintln!("  cloned {commit}");
    // The build tool and both servers run on one JDK, chosen from what the
    // project's own build allows, not from the ambient `JAVA_HOME`.
    let build_dir = prepare::build_directory(repo, &pristine);
    let selection = jdk::select(repo, &pristine, &build_dir, installed)
        .unwrap_or_else(|error| panic!("{error}"));
    let mut environment = selection.environment(std::env::var_os("PATH"));
    if repo.language == Language::Kotlin {
        // Some projects' build scripts cast publishing credentials to
        // `String` while configuring (strikt's `published` plugin), so
        // without them Gradle fails before any module exists and the Kotlin
        // LSP imports nothing. Gradle reads these as project properties.
        for property in ["ossrhToken", "ossrhTokenPassword"] {
            environment.push((
                format!("ORG_GRADLE_PROJECT_{property}"),
                "unused".to_owned(),
            ));
        }
    }
    let jdk_name = selection.jdk.describe();
    eprintln!("  JDK: {jdk_name}: {}", selection.why);
    prepare::fetch_dependencies(repo, &pristine, &environment);
    // Chosen from the whole set first, so asking for fewer priorities
    // never moves the places the others are asked about.
    let mut probes = probe::probes(&pristine, repo.language, budget);
    probes.retain(|probe| priorities.contains(&probe.method.priority()));
    eprintln!("  {} questions", probes.len());
    let repo_out = out.join(repo.name);
    std::fs::create_dir_all(&repo_out).expect("the output directory is writable");

    // What the reference server is called in the recordings and the report,
    // and how it says it has read the project.
    let (reference_name, extra_arguments, ready_markers) = match repo.language {
        Language::Java => (
            "jdtls",
            vec![
                "-data".to_owned(),
                work.path()
                    .join("jdtls-data")
                    .to_string_lossy()
                    .into_owned(),
            ],
            record::JDTLS_READY,
        ),
        Language::Kotlin => ("kotlin-lsp", Vec::new(), record::KOTLIN_LSP_READY),
    };
    let jdtls_file = repo_out.join(format!("{reference_name}.json"));
    let reusable = asked_for("JDTLS_COMPAT_REUSE")
        .then(|| Recording::load(&jdtls_file))
        .flatten()
        .filter(|recorded| recorded.is_reusable(&commit, &jdk_name, &probes));
    let jdtls_recording = match reusable {
        Some(recorded) => {
            eprintln!("  {reference_name}: reusing {}", jdtls_file.display());
            recorded
        }
        None => {
            let project = work.path().join(reference_name);
            prepare::copy_project(&pristine, &project);
            let server = Server {
                name: reference_name,
                command: reference.clone(),
                extra_arguments,
                ready_markers,
                open_progress: record::REFERENCE_PROGRESS,
                environment: environment.clone(),
                jdk: jdk_name.clone(),
            };
            let recording = runtime.block_on(record::record(
                &server,
                repo.name,
                &commit,
                &project,
                &probes,
                &repo_out.join(format!("{reference_name}.log")),
            ));
            if repo.language == Language::Kotlin {
                assert_kotlin_lsp_imported(&repo_out.join(format!("{reference_name}.log")));
            }
            recording.save(&jdtls_file);
            recording
        }
    };
    assert_reference_ready(reference_name, &jdtls_recording);

    let project = work.path().join("javak");
    prepare::copy_project(&pristine, &project);
    let server = Server {
        name: "javak-lsp",
        command: javak.clone(),
        extra_arguments: Vec::new(),
        ready_markers: record::JAVAK_READY,
        open_progress: OpenProgress::HoldsReady,
        environment,
        jdk: jdk_name,
    };
    let javak_recording = runtime.block_on(record::record(
        &server,
        repo.name,
        &commit,
        &project,
        &probes,
        &repo_out.join("javak.log"),
    ));
    javak_recording.save(&repo_out.join("javak.json"));

    if asked_for("JDTLS_COMPAT_KEEP") {
        let kept = work.keep();
        eprintln!("  kept {}", kept.display());
    }
    // Both servers are gone by now: their sessions were dropped.
    std::thread::sleep(Duration::from_millis(100));
    report::compare(&jdtls_recording, &javak_recording)
}

/// `JDTLS_COMPAT_PRIORITY`: `P0`, `P0,P1`… or nothing for all.
fn priorities() -> Vec<Priority> {
    let value = std::env::var("JDTLS_COMPAT_PRIORITY").unwrap_or_default();
    Priority::parse_list(&value).unwrap_or_else(|error| panic!("JDTLS_COMPAT_PRIORITY: {error}"))
}

fn selected_repos() -> Vec<&'static Repo> {
    let language = std::env::var("JDTLS_COMPAT_LANGUAGE").unwrap_or_default();
    let language = Some(language.trim())
        .filter(|language| !language.is_empty() && !language.eq_ignore_ascii_case("all"))
        .map(|language| {
            Language::parse(language)
                .unwrap_or_else(|error| panic!("JDTLS_COMPAT_LANGUAGE: {error}"))
        });
    let wanted = std::env::var("JDTLS_COMPAT_REPOS").unwrap_or_default();
    let wanted: Vec<&str> = wanted
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    REPOS
        .iter()
        .filter(|repo| wanted.is_empty() || wanted.contains(&repo.name))
        .filter(|repo| language.is_none_or(|language| repo.language == language))
        .collect()
}

/// Whether `JDTLS_COMPAT_REPOS` names projects that all exist, none of the
/// language `JDTLS_COMPAT_LANGUAGE` asks for.
fn names_a_project_of_another_language() -> bool {
    let wanted = std::env::var("JDTLS_COMPAT_REPOS").unwrap_or_default();
    let names: Vec<&str> = wanted
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .collect();
    !names.is_empty()
        && std::env::var("JDTLS_COMPAT_LANGUAGE").is_ok_and(|language| !language.trim().is_empty())
        && names
            .iter()
            .all(|name| REPOS.iter().any(|repo| repo.name == *name))
}

fn output_directory() -> PathBuf {
    std::env::var("JDTLS_COMPAT_OUT").map_or_else(
        |_| Path::new(env!("CARGO_MANIFEST_DIR")).join("target/jdtls-compat"),
        PathBuf::from,
    )
}

/// `JDTLS_COMPAT_SEED`: a number, `random` for a new one (printed, so the
/// run can be replayed), or nothing for evenly spaced picks.
fn seed() -> Option<u64> {
    let value = std::env::var("JDTLS_COMPAT_SEED").unwrap_or_default();
    match value.trim() {
        "" => None,
        "random" => Some(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos() as u64 % 1_000_000_000),
        ),
        number => {
            Some(number.parse().unwrap_or_else(|_| {
                panic!("JDTLS_COMPAT_SEED={number} is not a number or `random`")
            }))
        }
    }
}

fn number(variable: &str, default: usize) -> usize {
    std::env::var(variable)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

/// A reference server that never said it had read the project answers
/// `[]`, `null` or a hover full of `@ERROR` to everything, and those are not
/// its answers about the code: counted, each would be a javak-lsp
/// disagreement that is not one. The project is listed as not compared (the
/// run's other projects go on) and the run is asked again.
fn assert_reference_ready(name: &str, recording: &record::Recording) {
    assert!(
        recording.ready,
        "{name} was not ready after {:.0}s, so its answers are not a reference and none was \
         compared; its log is in the project's output directory",
        recording.import_seconds
    );
}

/// The Kotlin LSP answers `[]`/`null` for everything outside the open file
/// when its Gradle build fails to load or configure, and that would be
/// recorded as its truth. Its own log (named on the `Log file:` line it
/// prints) says so: a failed build stops the run. A dependency one module
/// cannot resolve (strikt's docs module needs repositories that are gone)
/// leaves the other modules imported, so it is only reported.
fn assert_kotlin_lsp_imported(stderr_log: &Path) {
    let printed = std::fs::read_to_string(stderr_log).unwrap_or_default();
    let Some(log) = printed
        .lines()
        .find_map(|line| line.strip_prefix("Log file: "))
    else {
        return;
    };
    let log = std::fs::read_to_string(log.trim()).unwrap_or_default();
    let error = log
        .lines()
        .find(|line| line.contains("[IMPORT ERR]") && !line.trim_end().ends_with("[IMPORT ERR]:"))
        .map(|line| line.split("[IMPORT ERR]:").last().unwrap_or(line).trim());
    let build_failed = [
        "Load build failed",
        "Configure build failed",
        "Run build failed",
    ]
    .iter()
    .any(|stage| log.contains(&format!("[IMPORT PROGRESS]: {stage}")));
    match (build_failed, error) {
        (true, error) => panic!(
            "the Kotlin LSP could not import the project, so its answers are not a reference: {}",
            error.unwrap_or("its Gradle build failed")
        ),
        (false, Some(error)) => eprintln!("  kotlin-lsp: imported with an error: {error}"),
        (false, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn recording(ready: bool) -> record::Recording {
        record::Recording {
            server: "kotlin-lsp".to_owned(),
            repo: "konsist".to_owned(),
            commit: String::new(),
            jdk: String::new(),
            ready,
            import_seconds: 910.3,
            startup: None,
            answers: Vec::new(),
            documents: Vec::new(),
            open_then_definition: None,
        }
    }

    #[test]
    fn a_reference_that_was_ready_is_compared() {
        assert_reference_ready("kotlin-lsp", &recording(true));
    }

    #[test]
    #[should_panic(expected = "kotlin-lsp was not ready after 910s")]
    fn a_reference_that_never_was_ready_is_not_compared() {
        assert_reference_ready("kotlin-lsp", &recording(false));
    }
}
