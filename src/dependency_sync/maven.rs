//! Maven: `maven-dependency-plugin`'s `sources` goal downloads every
//! dependency's sources jar into the local repository; `list` reports each
//! resolved file's absolute path.
//!
//! One dependency Maven can't resolve fails its whole module before `list`
//! runs. Maven still downloads every other artifact first, so a second,
//! collection-only run (`tree`) names what the module depends on and the
//! jars are taken from the local repository; only what isn't there is
//! reported as unresolved, as IntelliJ's import does.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use super::{
    BuildToolFailure, Resolved, ResolvedDependency, RunFailure, SyncProblems, launch, probe_tool,
    run_build_tool_raw,
};

/// Pinned so the output format below never shifts under us. It needs
/// Maven 3.6.3 or newer.
pub(super) const DEPENDENCY_PLUGIN: &str = "org.apache.maven.plugins:maven-dependency-plugin:3.8.1";

/// Tried once when [`DEPENDENCY_PLUGIN`] refuses the project's Maven ("requires
/// Maven version 3.6.3"). Its `sources`, `list` and `copy` goals take the same
/// parameters and print the same lines (without the scope field and with the
/// ` -- module` suffix, which [`parse_output`] handles), and it runs on Maven
/// 3.0.5 and newer (checked on 3.0.5, 3.5.4 and 3.6.0).
pub(super) const FALLBACK_DEPENDENCY_PLUGIN: &str =
    "org.apache.maven.plugins:maven-dependency-plugin:3.1.2";

/// Reports the local repository's path in the run that recovers from a
/// failed module ([`recover_from_local_repository`]).
const HELP_PLUGIN: &str = "org.apache.maven.plugins:maven-help-plugin:3.5.1";

/// The oldest Maven [`FALLBACK_DEPENDENCY_PLUGIN`] declares it needs, used
/// when Maven's own message doesn't say.
const MINIMUM_MAVEN: &str = "3.0";

/// What Maven prints when a plugin needs a newer Maven than the one running.
pub(super) fn requires_newer_maven(output: &str) -> bool {
    output.contains("requires Maven version")
}

pub(crate) fn resolve(
    root: &Path,
    launcher: &Path,
    output_file: &Path,
) -> Result<Resolved, BuildToolFailure> {
    let mut plugin = DEPENDENCY_PLUGIN;
    let first = run_dependency_goals(
        root,
        launcher,
        output_file,
        SiblingModules::FromRepository,
        &mut plugin,
    )?;
    let modules = match first {
        ModulesResolved::All => ModulesResolved::All,
        first @ ModulesResolved::Some { .. } => {
            // A module depending on a sibling's SNAPSHOT that was never
            // installed can't resolve from the local repository. Run again
            // with the `compile` phase in the session, which lets Maven's
            // reactor serve each sibling from its own build output instead.
            let first_output = std::fs::read_to_string(output_file).unwrap_or_default();
            let _ = std::fs::remove_file(output_file);
            match run_dependency_goals(
                root,
                launcher,
                output_file,
                SiblingModules::FromReactor,
                &mut plugin,
            ) {
                Ok(ModulesResolved::All) => ModulesResolved::All,
                _ => {
                    let _ = std::fs::write(output_file, first_output);
                    first
                }
            }
        }
    };
    let listed = parse_output(&std::fs::read_to_string(output_file).unwrap_or_default());
    let recovered = match &modules {
        ModulesResolved::All => Recovered::default(),
        ModulesResolved::Some { .. } => {
            let (repository, tree) = run_tree(root, launcher, output_file, plugin);
            recover_from_local_repository(&tree, &repository, &listed)
        }
    };
    resolved_from(listed, modules, recovered)
}

/// Runs `help:evaluate` (the local repository) and `dependency:tree` (what
/// each module depends on, collected without downloading, so a missing
/// artifact is only a warning). They run on their own: in the same run as
/// `list`, Maven would resolve the module first and fail it again.
/// Returns the local repository, `~/.m2/repository` when Maven didn't say,
/// and the tree text (empty when the run failed outright).
fn run_tree(root: &Path, launcher: &Path, output_file: &Path, plugin: &str) -> (PathBuf, String) {
    let tree_file = output_file.with_extension("tree");
    let repository_file = output_file.with_extension("repository");
    let _ = std::fs::remove_file(&tree_file);
    let _ = std::fs::remove_file(&repository_file);
    let mut command = launch(launcher);
    command
        .current_dir(root)
        .args(tree_arguments(plugin, &tree_file, &repository_file));
    if let Err(failure) = run_build_tool_raw(
        command,
        &format!("`{} dependency:tree`", launcher.display()),
    ) {
        log::info!(
            "dependency sync: `dependency:tree` failed too, using what it wrote: {}",
            failure.output().lines().last().unwrap_or_default()
        );
    }
    let tree = std::fs::read_to_string(&tree_file).unwrap_or_default();
    let repository = std::fs::read_to_string(&repository_file)
        .ok()
        .map(|text| PathBuf::from(text.trim()))
        .filter(|path| path.is_absolute())
        .or_else(|| crate::util::home_dir().map(|home| home.join(".m2").join("repository")))
        .unwrap_or_default();
    let _ = std::fs::remove_file(&tree_file);
    let _ = std::fs::remove_file(&repository_file);
    (repository, tree)
}

pub(crate) fn tree_arguments(plugin: &str, tree_file: &Path, repository_file: &Path) -> Vec<String> {
    vec![
        "--batch-mode".to_owned(),
        "--quiet".to_owned(),
        "--fail-at-end".to_owned(),
        format!("{HELP_PLUGIN}:evaluate"),
        "-Dexpression=settings.localRepository".to_owned(),
        // Every module writes the same value to the same file.
        format!("-Doutput={}", repository_file.display()),
        format!("{plugin}:tree"),
        format!("-DoutputFile={}", tree_file.display()),
        "-DappendOutput=true".to_owned(),
    ]
}

/// What the local repository holds of a failed module's dependencies.
#[derive(Debug, Default)]
pub(crate) struct Recovered {
    /// Dependencies `list` didn't report whose jar is in the local
    /// repository (with the sources jar when that is there too).
    pub(crate) dependencies: Vec<ResolvedDependency>,
    /// `group:artifact:version` of those whose jar is not.
    pub(crate) unresolved: Vec<String>,
}

/// Matches `dependency:tree`'s artifacts against the local `repository`:
/// each one `listed` doesn't hold already is found by its repository path
/// (`group/as/dirs/artifact/version/artifact-version[-classifier].jar`).
/// A module of the build itself (the first line of each module's tree) is
/// source, not a library, and never counts as unresolved.
pub(crate) fn recover_from_local_repository(
    tree: &str,
    repository: &Path,
    listed: &[ResolvedDependency],
) -> Recovered {
    let artifacts = parse_tree(tree);
    let modules: HashSet<String> = artifacts
        .iter()
        .filter(|artifact| artifact.module)
        .map(|artifact| artifact.coordinate())
        .collect();
    let mut seen: HashSet<String> = listed
        .iter()
        .map(|dependency| dependency.coordinate.clone())
        .collect();
    let mut recovered = Recovered::default();
    for artifact in artifacts.iter().filter(|artifact| !artifact.module) {
        let coordinate = artifact.coordinate();
        if modules.contains(&coordinate) || !seen.insert(coordinate.clone()) {
            continue;
        }
        let Some(extension) = artifact.extension() else {
            continue;
        };
        let directory = artifact
            .group
            .split('.')
            .fold(repository.to_path_buf(), |path, part| path.join(part))
            .join(&artifact.artifact)
            .join(&artifact.version);
        let base = format!("{}-{}", artifact.artifact, artifact.version);
        let jar = match artifact.classifier() {
            Some(classifier) => directory.join(format!("{base}-{classifier}.{extension}")),
            None => directory.join(format!("{base}.{extension}")),
        };
        if !jar.is_file() {
            recovered.unresolved.push(coordinate);
            continue;
        }
        let sources = directory.join(format!("{base}-sources.jar"));
        recovered.dependencies.push(ResolvedDependency {
            coordinate,
            jar: Some(jar),
            sources: sources.is_file().then_some(sources),
            decompiled: None,
            test_only_in: Vec::new(),
        });
    }
    recovered
}

/// One artifact line of `dependency:tree`'s text output.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TreeArtifact {
    group: String,
    artifact: String,
    kind: String,
    classifier: Option<String>,
    version: String,
    /// The module the tree is for, not one of its dependencies.
    module: bool,
}

impl TreeArtifact {
    fn coordinate(&self) -> String {
        format!("{}:{}:{}", self.group, self.artifact, self.version)
    }

    /// The file extension of the artifact's type, `None` for one that
    /// holds no classes (`pom`, `war`, `zip`, …).
    fn extension(&self) -> Option<&'static str> {
        matches!(
            self.kind.as_str(),
            "jar" | "test-jar" | "bundle" | "maven-plugin" | "ejb" | "ejb-client"
        )
        .then_some("jar")
    }

    /// The classifier, including the one a type implies.
    fn classifier(&self) -> Option<&str> {
        self.classifier.as_deref().or(match self.kind.as_str() {
            "test-jar" => Some("tests"),
            "ejb-client" => Some("client"),
            _ => None,
        })
    }
}

/// Parse `dependency:tree`'s text output: per module, the module's line
/// (`group:artifact:packaging:version`), then one indented
/// `+- group:artifact:type[:classifier]:version:scope` line per dependency,
/// optionally followed by ` (optional)` or a note in parentheses.
pub(crate) fn parse_tree(text: &str) -> Vec<TreeArtifact> {
    text.lines()
        .filter_map(|line| {
            let module = line.starts_with(|c: char| c.is_ascii_alphanumeric());
            let line = line.trim_start_matches(['|', '+', '\\', '-', ' ']);
            let line = line.split(" (").next().unwrap_or(line).trim();
            let fields: Vec<&str> = line.split(':').collect();
            let (group, artifact, kind, classifier, version) = match fields.as_slice() {
                [group, artifact, kind, version] if module => (group, artifact, kind, None, version),
                [group, artifact, kind, version, _scope] if !module => {
                    (group, artifact, kind, None, version)
                }
                [group, artifact, kind, classifier, version, _scope] if !module => {
                    (group, artifact, kind, Some(classifier), version)
                }
                _ => return None,
            };
            if [group, artifact, kind, version]
                .iter()
                .any(|field| field.is_empty() || field.contains(' '))
            {
                return None;
            }
            Some(TreeArtifact {
                group: (*group).to_owned(),
                artifact: (*artifact).to_owned(),
                kind: (*kind).to_owned(),
                classifier: classifier.map(|classifier| (*classifier).to_owned()),
                version: (*version).to_owned(),
                module,
            })
        })
        .collect()
}

/// Where a reactor module's dependency on a sibling module is resolved from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SiblingModules {
    /// The local repository, as a plain `dependency:list` run does: only a
    /// sibling that was installed there resolves.
    FromRepository,
    /// The reactor: the `compile` phase joins the session (with compilation
    /// itself skipped), so Maven serves each sibling from its build output.
    FromReactor,
}

#[cfg(test)]
pub(crate) fn dependency_goal_arguments(
    output_file: &Path,
    siblings: SiblingModules,
) -> Vec<String> {
    goal_arguments(DEPENDENCY_PLUGIN, output_file, siblings)
}

fn goal_arguments(plugin: &str, output_file: &Path, siblings: SiblingModules) -> Vec<String> {
    // One module that can't resolve must not hide every other module's
    // dependencies: `--fail-at-end` keeps going past it.
    let mut arguments: Vec<String> = ["--batch-mode", "--quiet", "--fail-at-end"]
        .map(str::to_owned)
        .to_vec();
    if siblings == SiblingModules::FromReactor {
        arguments.push("-Dmaven.main.skip=true".to_owned());
        arguments.push("compile".to_owned());
    }
    arguments.extend([
        format!("{plugin}:sources"),
        format!("{plugin}:list"),
        "-DoutputAbsoluteArtifactFilename=true".to_owned(),
        format!("-DoutputFile={}", output_file.display()),
        // Every module of a multi-module build appends to the same file.
        "-DappendOutput=true".to_owned(),
    ]);
    arguments
}

/// Runs the goals with `*plugin`; where Maven refuses that plugin as too
/// new for it, runs them once more with [`FALLBACK_DEPENDENCY_PLUGIN`] (and
/// leaves `*plugin` there for the next run).
fn run_dependency_goals(
    root: &Path,
    launcher: &Path,
    output_file: &Path,
    siblings: SiblingModules,
    plugin: &mut &'static str,
) -> Result<ModulesResolved, BuildToolFailure> {
    let run = |plugin: &str| {
        let mut command = launch(launcher);
        command
            .current_dir(root)
            .args(goal_arguments(plugin, output_file, siblings));
        run_build_tool_raw(
            command,
            &format!(
                "`{} dependency:sources dependency:list`",
                launcher.display()
            ),
        )
    };
    let mut run_result = run(plugin);
    if *plugin == DEPENDENCY_PLUGIN
        && matches!(&run_result, Err(failure) if requires_newer_maven(failure.output()))
    {
        log::info!(
            "dependency sync: this Maven is too old for {DEPENDENCY_PLUGIN}; \
             using {FALLBACK_DEPENDENCY_PLUGIN}"
        );
        *plugin = FALLBACK_DEPENDENCY_PLUGIN;
        let _ = std::fs::remove_file(output_file);
        run_result = run(plugin);
    }
    match run_result {
        Ok(()) => Ok(ModulesResolved::All),
        Err(failure @ RunFailure::Other(_)) => match failure.into_failure() {
            BuildToolFailure::Failed(message) => Ok(ModulesResolved::Some { failure: message }),
            not_found => Err(not_found),
        },
        Err(RunFailure::Exited { output, .. }) => Ok(ModulesResolved::Some {
            failure: explain_failure(launcher, &output),
        }),
    }
}

/// What to tell the person about a failed Maven run: one short message
/// naming the cause, not Maven's report (that stays in the log).
pub(crate) fn explain_failure(launcher: &Path, output: &str) -> String {
    if let Some(message) = unreachable_repository(output) {
        return message;
    }
    // Maven 2 only prints "BUILD ERROR" for goals it can't run, and a newer
    // Maven names the plugin's requirement: either way, ask which Maven it is
    // (only now, after the failure) and say so when it is too old.
    let version_text = probe_tool(launcher, "-v");
    let found = version_text.as_deref().and_then(maven_version);
    let too_old = requires_newer_maven(output)
        || found.is_some_and(|version| {
            version
                .split('.')
                .next()
                .and_then(|major| major.parse::<u32>().ok())
                .is_some_and(|major| major < 3)
        });
    if too_old {
        let found = found.map_or_else(
            || "The Maven used by this project".to_owned(),
            |version| format!("Maven {version}"),
        );
        let minimum = required_maven_version(output).unwrap_or(MINIMUM_MAVEN);
        return format!(
            "{found} is too old: javak-lsp's dependency sync requires at least Maven {minimum}. \
             Upgrade Maven (for a wrapper, raise distributionUrl in \
             .mvn/wrapper/maven-wrapper.properties)."
        );
    }
    summarize_failure(output)
}

/// The version after `requires Maven version` in Maven's message.
fn required_maven_version(output: &str) -> Option<&str> {
    let (_, rest) = output.split_once("requires Maven version ")?;
    let version = rest
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .next()?;
    let version = version.trim_end_matches('.');
    (!version.is_empty()).then_some(version)
}

/// The version of `mvn -v`'s first line, `Apache Maven 3.0.5 (...)`.
fn maven_version(output: &str) -> Option<&str> {
    let (_, rest) = output.split_once("Apache Maven ")?;
    rest.split_whitespace().next()
}

/// A failed Maven run in one to three short lines: a repository that
/// couldn't be reached is named; otherwise Maven's first error lines, with
/// its `[ERROR]` prefixes and help boilerplate removed.
fn summarize_failure(output: &str) -> String {
    const LIMIT: usize = 400;
    if let Some(message) = unreachable_repository(output) {
        return message;
    }
    let details = super::failure_details(output);
    let mut lines: Vec<String> = details
        .lines()
        .map(|line| line.trim_start_matches("[ERROR]").trim())
        .filter(|line| !line.is_empty() && !line.starts_with("-> ["))
        .map(|line| line.trim_end_matches("-> [Help 1]").trim().to_owned())
        .collect();
    lines.truncate(3);
    let mut text = lines.join("\n");
    if text.chars().count() > LIMIT {
        text = text.chars().take(LIMIT).collect::<String>() + "...";
    }
    if text.is_empty() {
        text = "Maven failed without saying why".to_owned();
    }
    format!("Maven failed: {text}")
}

/// `Could not transfer artifact g:a:t:v from/to id (url): reason` →
/// a sentence naming the repository and why it failed.
fn unreachable_repository(output: &str) -> Option<String> {
    let line = output
        .lines()
        .find(|line| line.contains("Could not transfer artifact"))?;
    let (_, rest) = line.split_once("Could not transfer artifact ")?;
    let (artifact, rest) = rest
        .split_once(" from/to ")
        .or_else(|| rest.split_once(" from "))?;
    let (repository, reason) = rest.split_once("): ")?;
    let (id, url) = repository.split_once(" (")?;
    let artifact = artifact.split_whitespace().next()?;
    let reason: String = reason.trim().chars().take(160).collect();
    Some(format!(
        "Maven could not reach the repository {id} ({url}) for {artifact}: {reason}. \
         Check the network and the repositories in the project's pom.xml or settings.xml."
    ))
}

/// Whether every module of the build resolved its dependencies.
pub(crate) enum ModulesResolved {
    All,
    /// Maven failed, but the modules it got through before (or around, with
    /// `--fail-at-end`) the failure may still have written their list.
    Some {
        failure: String,
    },
}

/// The sync result for the dependencies Maven listed and those `recovered`
/// from the local repository for the modules that failed. A partial result
/// is kept — every library that resolved is still the right one — with what
/// didn't resolve in its `problems`, and marked incomplete so a later sync
/// tries again; a failed run that left nothing at all is the failure itself.
pub(crate) fn resolved_from(
    mut dependencies: Vec<ResolvedDependency>,
    modules: ModulesResolved,
    recovered: Recovered,
) -> Result<Resolved, BuildToolFailure> {
    let mut problems = SyncProblems::default();
    let incomplete = match modules {
        ModulesResolved::All => false,
        ModulesResolved::Some { failure }
            if dependencies.is_empty() && recovered.dependencies.is_empty() =>
        {
            return Err(BuildToolFailure::Failed(failure));
        }
        ModulesResolved::Some { failure } => {
            log::warn!(
                "dependency sync: some Maven modules could not resolve; using the {} \
                 dependencies listed and the {} found in the local repository, without {:?}: \
                 {failure}",
                dependencies.len(),
                recovered.dependencies.len(),
                recovered.unresolved
            );
            dependencies.extend(recovered.dependencies);
            dependencies.sort_by(|a, b| a.coordinate.cmp(&b.coordinate));
            for coordinate in recovered.unresolved {
                problems.add(coordinate, None);
            }
            problems.reason = Some(failure);
            true
        }
    };
    // Maven's `sources` goal reports a missing and a failed download alike
    // ("NOT been resolved"), so a complete Maven result is never marked
    // incomplete.
    Ok(Resolved {
        dependencies,
        incomplete_sources: incomplete,
        decompiler: None,
        modules: Vec::new(),
        problems,
    })
}

/// Parse `dependency:sources` / `dependency:list` output. Both goals write
/// `group:artifact:type[:classifier]:version[:scope]:/abs/path` lines (the
/// two goals order the fields differently), optionally followed by
/// ` -- module …`. A path ending in `-sources.jar` is a sources jar; the
/// version is the field the file name is built from (`artifact-VERSION…`).
pub(crate) fn parse_output(text: &str) -> Vec<ResolvedDependency> {
    let mut by_coordinate: BTreeMap<String, ResolvedDependency> = BTreeMap::new();
    for line in text.lines() {
        let Some((fields, path)) = split_dependency_line(line) else {
            continue;
        };
        let [group, artifact, ..] = fields.as_slice() else {
            continue;
        };
        // Split on both separators: a Windows path read on any host.
        let path_text = path.to_string_lossy().into_owned();
        let file_name = path_text.rsplit(['/', '\\']).next().unwrap_or_default();
        let Some(version) = fields[2..]
            .iter()
            .find(|field| file_name.starts_with(&format!("{artifact}-{field}")))
        else {
            continue;
        };
        let coordinate = format!("{group}:{artifact}:{version}");
        let entry = by_coordinate
            .entry(coordinate.clone())
            .or_insert_with(|| ResolvedDependency {
                coordinate,
                jar: None,
                sources: None,
                decompiled: None,
                test_only_in: Vec::new(),
            });
        if file_name.ends_with("-sources.jar") {
            entry.sources = Some(path);
        } else if file_name.ends_with(".jar") {
            entry.jar = Some(path);
        }
    }
    by_coordinate.into_values().collect()
}

/// `(colon-separated fields, absolute path)` of one artifact line, or `None`
/// for headers and blank lines. The path starts at the first `:/` (Unix) or
/// `:X:\` / `:X:/` (Windows drive) — the fields themselves never contain one.
fn split_dependency_line(line: &str) -> Option<(Vec<&str>, PathBuf)> {
    let line = line.trim();
    let line = line.split(" -- ").next().unwrap_or(line);
    let bytes = line.as_bytes();
    let path_start = (0..bytes.len().saturating_sub(1)).find(|&index| {
        let unix_path = bytes[index] == b':' && bytes[index + 1] == b'/';
        let windows_path = bytes[index] == b':'
            && bytes.get(index + 2) == Some(&b':')
            && bytes[index + 1].is_ascii_alphabetic()
            && matches!(bytes.get(index + 3), Some(b'\\') | Some(b'/'));
        unix_path || windows_path
    })?;
    let fields: Vec<&str> = line[..path_start].split(':').collect();
    if fields.len() < 4 {
        return None;
    }
    Some((fields, PathBuf::from(&line[path_start + 1..])))
}
