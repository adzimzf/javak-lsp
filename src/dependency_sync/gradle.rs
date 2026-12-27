//! Gradle: resolve dependencies and download their sources through an init
//! script (`javak-lsp-dependencies.gradle`), using the project's own Gradle.

use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{
    BuildToolFailure, ReportedModule, Resolved, ResolvedDependency, RunFailure, launch, probe_tool,
    run_build_tool_raw,
};

const INIT_SCRIPT: &str = include_str!("javak-lsp-dependencies.gradle");
const INIT_SCRIPT_FILE: &str = "javak-lsp-dependencies.gradle";
const TASK: &str = "javakLspDependencies";
const CONFIGURATION_CACHE_OPTION: &str = "--no-configuration-cache";

/// Gradle's reply to an option it doesn't have: the option's name, then its
/// usage text.
pub(super) fn option_unknown(output: &str) -> bool {
    output.contains(&format!(
        "Unknown command-line option '{CONFIGURATION_CACHE_OPTION}'"
    ))
}

/// Whether Gradle failed because it can't run on the Java it was started
/// with (its Groovy and class-file reader are older than that Java).
pub(super) fn java_unsupported(output: &str) -> bool {
    output.contains("Unsupported class file major version")
        || output.contains("Could not initialize class org.codehaus.groovy")
        || output.contains("Unsupported Java")
        || output.contains("Could not determine java version")
        || output.contains("requires Java")
        || output.contains("requires JVM")
}

/// The oldest Gradle that runs on `java` (its major version), from Gradle's
/// compatibility matrix; `None` for a Java newer than the table.
pub(super) fn minimum_gradle_for_java(java: u32) -> Option<&'static str> {
    Some(match java {
        9 => "4.3",
        10 => "4.7",
        11 => "5.0",
        12 => "5.4",
        13 => "6.0",
        14 => "6.3",
        15 => "6.7",
        16 => "7.0",
        17 => "7.3",
        18 => "7.5",
        19 => "7.6",
        20 => "8.1",
        21 => "8.5",
        22 => "8.8",
        23 => "8.10",
        24 => "8.14",
        25 => "9.1",
        _ => return None,
    })
}

/// What to tell the person about a failed Gradle run. A Gradle that can't
/// run on the machine's Java, or an unknown option, is explained from
/// `gradle --version` (asked only now, after the failure); other failures
/// keep the last lines Gradle printed. The tool's full output is in the log.
pub(crate) fn explain_failure(launcher: &Path, output: &str) -> String {
    if java_unsupported(output) {
        let version_text = probe_tool(launcher, "--version").unwrap_or_default();
        let gradle = field(&version_text, "Gradle ");
        let java = field(&version_text, "JVM:").and_then(java_major);
        return java_unsupported_message(gradle, java);
    }
    format!("Gradle failed:\n{}", super::failure_details(output))
}

pub(super) fn java_unsupported_message(gradle: Option<&str>, java: Option<u32>) -> String {
    let this_gradle = gradle.map_or("This Gradle".to_owned(), |version| {
        format!("Gradle {version}")
    });
    let on_java = java.map_or("the Java it runs on".to_owned(), |major| {
        format!("Java {major}")
    });
    let advice = match java {
        // A Java older than Gradle needs: only a newer Java helps.
        Some(major) if major <= 8 => String::new(),
        Some(major) => match minimum_gradle_for_java(major) {
            Some(minimum) => format!(
                ", or upgrade Gradle to at least {minimum}, the minimum that supports {on_java}"
            ),
            None => ", or upgrade Gradle to a release that supports it".to_owned(),
        },
        None => ", or upgrade Gradle to a release that supports it".to_owned(),
    };
    format!(
        "{this_gradle} does not support {on_java}, which runs it, so javak-lsp's dependency \
         sync cannot run. Run Gradle with a Java it supports (set JAVA_HOME){advice}."
    )
}

/// The text after `prefix` on the line of `text` that starts with it.
fn field<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.trim().strip_prefix(prefix))
        .map(str::trim)
        .and_then(|rest| rest.split_whitespace().next())
}

/// `21.0.13.1` → 21, `1.8.0_392` → 8.
pub(super) fn java_major(version: &str) -> Option<u32> {
    let mut parts = version.split(['.', '_', '-', '+']);
    let first: u32 = parts.next()?.parse().ok()?;
    if first == 1 {
        parts.next()?.parse().ok()
    } else {
        Some(first)
    }
}

/// One line of the init script's output: a dependency, one that could not
/// be resolved, a project and its source directories, or the trailing
/// `{"incompleteSources":true}` marker.
#[derive(Deserialize)]
#[serde(untagged)]
enum GradleOutputLine {
    Dependency {
        coordinate: String,
        jar: Option<PathBuf>,
        sources: Option<PathBuf>,
        #[serde(default, rename = "testOnlyIn")]
        test_only_in: Vec<PathBuf>,
    },
    Status {
        #[serde(rename = "incompleteSources")]
        incomplete_sources: bool,
    },
    Decompiler {
        decompiler: PathBuf,
    },
    /// A dependency the project declares that Gradle could not resolve.
    Unresolved {
        unresolved: String,
        reason: Option<String>,
    },
    Module {
        #[allow(dead_code)]
        module: String,
        #[serde(flatten)]
        reported: ReportedModule,
    },
}

/// Run the init script's task in `root` with `launcher` (`./gradlew` or
/// `gradle`) and read back what it resolved.
pub(crate) fn resolve(
    root: &Path,
    launcher: &Path,
    work_dir: &Path,
    output_file: &Path,
    decompiler: Option<&str>,
) -> Result<Resolved, BuildToolFailure> {
    let script = work_dir.join(INIT_SCRIPT_FILE);
    std::fs::write(&script, INIT_SCRIPT)
        .map_err(|error| format!("cannot write {}: {error}", script.display()))?;
    let run = |configuration_cache_option: bool| {
        let mut command = launch(launcher);
        command
            .current_dir(root)
            .arg("--init-script")
            .arg(&script)
            .args(["--quiet", "--console=plain"]);
        if configuration_cache_option {
            // The task reads the whole model at execution time, which the
            // configuration cache rejects; the project's own setting must
            // not make the sync fail.
            command.arg(CONFIGURATION_CACHE_OPTION);
        }
        command.arg(format!("-DjavakLsp.output={}", output_file.display()));
        if let Some(coordinate) = decompiler {
            command.arg(format!("-DjavakLsp.decompiler={coordinate}"));
        }
        command.arg(TASK);
        run_build_tool_raw(command, &format!("`{} {TASK}`", launcher.display()))
    };
    let mut result = run(true);
    if matches!(&result, Err(failure) if option_unknown(failure.output())) {
        // Gradle before 6.6 has no configuration cache, so nothing to turn
        // off (and it rejects the option). Run again without it.
        log::info!(
            "dependency sync: this Gradle has no {CONFIGURATION_CACHE_OPTION}; running without it"
        );
        result = run(false);
    }
    result.map_err(|failure| match failure {
        RunFailure::Exited { output, .. } => {
            BuildToolFailure::Failed(explain_failure(launcher, &output))
        }
        other => other.into_failure(),
    })?;
    let text = std::fs::read_to_string(output_file)
        .map_err(|error| format!("Gradle wrote no dependency list: {error}"))?;
    Ok(parse_output(&text))
}

/// Parse the init script's JSON-lines output; unreadable lines are skipped.
pub(crate) fn parse_output(text: &str) -> Resolved {
    let mut resolved = Resolved::default();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<GradleOutputLine>(line) {
            Ok(GradleOutputLine::Dependency {
                coordinate,
                jar,
                sources,
                test_only_in,
            }) => resolved.dependencies.push(ResolvedDependency {
                coordinate,
                jar,
                sources,
                decompiled: None,
                test_only_in,
            }),
            Ok(GradleOutputLine::Status { incomplete_sources }) => {
                resolved.incomplete_sources |= incomplete_sources;
            }
            Ok(GradleOutputLine::Decompiler { decompiler }) => {
                resolved.decompiler = Some(decompiler);
            }
            Ok(GradleOutputLine::Unresolved { unresolved, reason }) => {
                resolved.problems.add(unresolved, reason);
            }
            Ok(GradleOutputLine::Module { reported, .. }) => {
                resolved.modules.push(reported);
            }
            Err(_) => {}
        }
    }
    resolved
}
