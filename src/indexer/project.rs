//! The projects of a workspace, found the way jdtls imports them: every
//! Maven and Gradle build in the workspace, each of its modules, and each
//! module's source roots and Java level.
//!
//! jdtls looks for build files up to five directories down, and a build it
//! finds is imported whole, through the build tool: the modules a Maven
//! `pom.xml` lists, the projects a Gradle `settings.gradle` includes. A
//! module's files are compiled from its own source roots (`src/main/java`
//! unless its build says otherwise) at its own Java level.
//!
//! What the build files say is read here without running the build: the
//! `<modules>`, `<sourceDirectory>` and compiler levels of a `pom.xml`, the
//! `include`, `includeFlat`, `includeBuild` and `projectDir` of a Gradle
//! settings file. Where Gradle itself has said where each project keeps
//! its sources (the dependency sync asks it, [`ReportedModule`]), that
//! replaces what the files alone suggest.
//!
//! A workspace with no build file at all is one module at its root, with
//! the default source roots.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use crate::dependency_sync::{ReportedModule, declared_java_version, declared_lowest_java_version};
use crate::language::Language;

use super::layout;

/// How far below the workspace jdtls looks for a build file.
const SEARCH_DEPTH: usize = 5;

/// Directories never searched for build files: version control, IDE state,
/// build output, and jdtls's default `java.import.exclusions`.
const NOT_PROJECTS: &[&str] = &[
    ".git",
    ".gradle",
    ".idea",
    ".kotlin",
    ".metadata",
    "build",
    "target",
    "out",
    "node_modules",
    "archetype-resources",
];

const POM: &str = "pom.xml";
const GRADLE_SETTINGS: &[&str] = &["settings.gradle.kts", "settings.gradle"];
const GRADLE_BUILDS: &[&str] = &["build.gradle.kts", "build.gradle"];

/// The modules of a workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Projects {
    pub modules: Vec<Module>,
    /// The root directories of the Gradle builds that have a settings file.
    settings_dirs: Vec<PathBuf>,
    /// The settings files with an `include` whose argument is not a string
    /// literal: the projects [`included`] reads from them are not all.
    computed_includes: Vec<PathBuf>,
    /// Whether the build tool named at least one module of the workspace
    /// ([`Self::apply_reported`]).
    gradle_reported: bool,
}

/// One module: a directory its build compiles as a unit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    pub dir: PathBuf,
    /// What jdtls names the project: a Maven module's `artifactId`, a Gradle
    /// build's `rootProject.name` (its directory's name for any other
    /// project), the directory's name for a workspace with no build.
    pub name: String,
    pub roots: Vec<SourceRoot>,
    /// Its build file, where the settings file gives it a name of its own
    /// (`buildFileName`).
    pub build_file: Option<PathBuf>,
    /// The Java source level its build names, or the one it inherits.
    pub java_level: Option<u32>,
}

/// A directory a module's packages start at.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRoot {
    pub dir: PathBuf,
    /// Only Kotlin is compiled from it (`src/main/kotlin`): a Java file
    /// there is in no package.
    pub kotlin_only: bool,
}

impl Projects {
    /// Every module of every build below `workspace`; one module at the
    /// workspace itself when there is no build.
    pub fn discover(workspace: &Path) -> Self {
        let mut projects = Self::default();
        let mut seen = HashSet::new();
        let (maven, gradle) = build_roots(workspace);
        for root in gradle {
            projects.gradle_build(&root, workspace, &mut seen);
        }
        for root in maven {
            projects.maven_module(&root, None, &mut seen);
        }
        if projects.modules.is_empty() {
            projects = Self::single(workspace);
            projects.modules[0].java_level = level_of(workspace);
        }
        projects
    }

    /// The workspace as one module at its root, with the default source
    /// roots: a workspace without a build.
    pub fn single(workspace: &Path) -> Self {
        Self {
            settings_dirs: Vec::new(),
            computed_includes: Vec::new(),
            gradle_reported: false,
            modules: vec![Module {
                name: directory_name(workspace),
                dir: workspace.to_path_buf(),
                roots: default_roots(workspace, None, None),
                build_file: None,
                java_level: None,
            }],
        }
    }

    /// The module whose directory holds `path`: the innermost one, since a
    /// Maven parent's directory holds its modules'.
    pub fn module_of(&self, path: &Path) -> Option<&Module> {
        self.modules
            .iter()
            .filter(|module| path.starts_with(&module.dir))
            .max_by_key(|module| module.dir.components().count())
    }

    /// The source root `path` is in, for a file of `language`.
    pub fn source_root_of(&self, path: &Path, language: Language) -> Option<&Path> {
        self.module_of(path)?
            .roots
            .iter()
            .filter(|root| !(root.kotlin_only && language == Language::Java))
            .filter(|root| path.starts_with(&root.dir))
            .max_by_key(|root| root.dir.components().count())
            .map(|root| root.dir.as_path())
    }

    /// Whether `path` is in a source directory (`<dir>/src/<set>/kotlin`)
    /// of a directory that the settings file of its Gradle build does not
    /// include. Gradle compiles no such directory, so it has no module.
    pub fn outside_build(&self, path: &Path) -> bool {
        let Some(module) = self.module_of(path) else {
            return false;
        };
        if !self.settings_dirs.contains(&module.dir)
            || module.roots.iter().any(|root| path.starts_with(&root.dir))
        {
            return false;
        }
        let Ok(below) = path.strip_prefix(&module.dir) else {
            return false;
        };
        let parts: Vec<&std::ffi::OsStr> = below.iter().collect();
        // `buildSrc` is a build of its own, which Gradle adds by itself, and
        // the build's own `src` is not a directory of another project.
        if parts.first().is_some_and(|first| *first == "buildSrc" || *first == "src") {
            return false;
        }
        let Some(source) = parts
            .windows(3)
            .position(|part| part[0] == "src" && (part[2] == "kotlin" || part[2] == "java"))
        else {
            return false;
        };
        // A directory with its own settings file is a build of its own.
        source > 0
            && !(1..=source).any(|depth| {
                let mut dir = module.dir.clone();
                dir.extend(&parts[..depth]);
                GRADLE_SETTINGS.iter().any(|name| dir.join(name).is_file())
            })
    }

    /// Whether `path` is in a build other than the one its module is in:
    /// [`Self::outside_build`] holds, or a directory strictly between the
    /// module and the file holds a Gradle settings file or a `pom.xml`.
    /// A file in a source root of its module, a file in `buildSrc`, and a
    /// file where no build is known are not in another build. `nested`
    /// caches per directory whether it holds a build file, so a request
    /// checks each directory once.
    pub fn in_other_build(&self, path: &Path, nested: &mut HashMap<PathBuf, bool>) -> bool {
        let Some(module) = self.module_of(path) else {
            return false;
        };
        let known = self.build_dir_of(module).is_some() || has_build_file(&module.dir, nested);
        if !known {
            return false;
        }
        // Where Gradle's settings file names projects it cannot read, the
        // directories it includes are not all known: only the nested-build
        // test is used then.
        if !self.unread_includes(module) && self.outside_build(path) {
            return true;
        }
        if module.roots.iter().any(|root| path.starts_with(&root.dir)) {
            return false;
        }
        let Ok(below) = path.strip_prefix(&module.dir) else {
            return false;
        };
        // `buildSrc` is a build Gradle adds by itself, so it stays searched.
        if below.iter().next().is_some_and(|first| first == "buildSrc") {
            return false;
        }
        path.ancestors()
            .skip(1)
            .take_while(|dir| *dir != module.dir)
            .any(|dir| has_build_file(dir, nested))
    }

    /// Whether the settings file of `module`'s Gradle build has an `include`
    /// with an argument that is not a literal, and Gradle named no module.
    fn unread_includes(&self, module: &Module) -> bool {
        !self.gradle_reported
            && self.build_dir_of(module).is_some_and(|root| {
                self.computed_includes
                    .iter()
                    .any(|dir| dir.as_path() == root)
            })
    }

    /// Whether the file at `from` compiles with the file at `declaring`:
    /// both are in one module, or the module of `from` names the other as a
    /// project dependency (`project(":lib")`, `projects.lib`; `api`
    /// dependencies of that module count too). A main source set does not
    /// see what a module names for its tests only (`testImplementation`).
    /// Files of two Gradle builds
    /// never see each other, nor does a build see a directory it does not
    /// include. Where no Gradle build is known, or the module of `from` has
    /// no build file to read, every file is seen.
    pub fn sees(&self, from: &Path, declaring: &Path) -> bool {
        let (Some(here), Some(there)) = (self.module_of(from), self.module_of(declaring)) else {
            return true;
        };
        if self.outside_build(declaring) && !self.outside_build(from) {
            return false;
        }
        if here.dir == there.dir {
            return true;
        }
        let (Some(root), Some(other_root)) = (self.build_dir_of(here), self.build_dir_of(there)) else {
            return true;
        };
        if root != other_root {
            return false;
        }
        let Some(text) = build_text(here) else {
            return true;
        };
        let main = from
            .strip_prefix(here.dir.join("src"))
            .ok()
            .and_then(|below| below.iter().next()?.to_str())
            .is_some_and(|set| set == "main" || set.ends_with("Main"));
        let mut own = project_dependencies(&text);
        own.retain(|dependency| !(main && dependency.tests_only));
        let mut wanted = vec![own];
        let mut checked = vec![here.dir.clone()];
        while let Some(dependencies) = wanted.pop() {
            for Dependency { name, .. } in dependencies {
                let Some(module) = self.project_named(root, &name) else {
                    continue;
                };
                if module.dir == there.dir {
                    return true;
                }
                if !checked.contains(&module.dir) {
                    checked.push(module.dir.clone());
                    if let Some(text) = build_text(module) {
                        wanted.push(
                            project_dependencies(&text)
                                .into_iter()
                                .filter(|dependency| dependency.api)
                                .collect(),
                        );
                    }
                }
            }
        }
        false
    }

    /// The root directory of the Gradle build that `module` is in.
    fn build_dir_of(&self, module: &Module) -> Option<&Path> {
        self.settings_dirs
            .iter()
            .filter(|dir| module.dir.starts_with(dir))
            .max_by_key(|dir| dir.components().count())
            .map(PathBuf::as_path)
    }

    /// The module that a dependency written as `name` (`:services:api`,
    /// `services.api`) is, in the build at `root`. The words are compared
    /// without case, dashes and underscores, as the type-safe accessors
    /// write them.
    fn project_named(&self, root: &Path, name: &str) -> Option<&Module> {
        let plain = |text: &str| -> String {
            text.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect()
        };
        let wanted: Vec<String> = name
            .trim_start_matches(':')
            .split([':', '.'])
            .map(plain)
            .collect();
        self.modules.iter().find(|module| {
            let Ok(below) = module.dir.strip_prefix(root) else {
                return false;
            };
            let parts: Vec<String> = below
                .iter()
                .map(|part| plain(&part.to_string_lossy()))
                .collect();
            parts == wanted
        })
    }

    /// The Java level of the module `path` is in.
    pub fn java_level_of(&self, path: &Path) -> Option<u32> {
        self.module_of(path)?.java_level
    }

    /// The Java level the module's main compilation uses: the lowest its
    /// build names, else the level it has.
    pub fn compiler_level_of(&self, path: &Path) -> Option<u32> {
        let module = self.module_of(path)?;
        declared_lowest_java_version(&module.dir)
            .and_then(|level| level.parse().ok())
            .or(module.java_level)
    }

    /// What Gradle said of its projects: each one's source directories
    /// replace those its files suggested, and a project the settings file
    /// hid from the reading (one a plugin adds) joins the modules.
    pub(crate) fn apply_reported(&mut self, reported: &[ReportedModule]) {
        self.gradle_reported = !reported.is_empty();
        for project in reported {
            let roots: Vec<SourceRoot> = project
                .java
                .iter()
                .map(|dir| SourceRoot {
                    dir: dir.clone(),
                    kotlin_only: false,
                })
                .chain(
                    project
                        .kotlin
                        .iter()
                        .filter(|dir| !project.java.contains(dir))
                        .map(|dir| SourceRoot {
                            dir: dir.clone(),
                            kotlin_only: true,
                        }),
                )
                .collect();
            let level = project
                .java_level
                .as_deref()
                .and_then(|level| level.parse().ok());
            match self
                .modules
                .iter_mut()
                .find(|module| module.dir == project.dir)
            {
                Some(module) => {
                    if !roots.is_empty() {
                        module.roots = roots;
                    }
                    module.java_level = level.or(module.java_level);
                }
                None => self.modules.push(Module {
                    name: directory_name(&project.dir),
                    dir: project.dir.clone(),
                    roots,
                    build_file: None,
                    java_level: level,
                }),
            }
        }
    }

    /// A Maven module and the modules it lists, each inheriting the Java
    /// level of the one that lists it unless it names its own.
    fn maven_module(&mut self, dir: &Path, parent_level: Option<u32>, seen: &mut HashSet<PathBuf>) {
        let dir = normalized(dir);
        if !seen.insert(dir.clone()) {
            return;
        }
        let Ok(pom) = std::fs::read_to_string(dir.join(POM)) else {
            return;
        };
        let build = xml_block(&pom, "build").unwrap_or_default();
        let main = xml_value(&build, "sourceDirectory").map(|path| maven_path(&dir, &path));
        let test = xml_value(&build, "testSourceDirectory").map(|path| maven_path(&dir, &path));
        let java_level = level_of(&dir).or(parent_level);
        let name = xml_value(&without_xml_block(&pom, "parent"), "artifactId")
            .unwrap_or_else(|| directory_name(&dir));
        self.modules.push(Module {
            name,
            roots: default_roots(&dir, main, test),
            build_file: None,
            dir: dir.clone(),
            java_level,
        });
        // Every `<module>`, those of profiles included: jdtls imports what
        // any profile may build.
        for module in xml_values(&pom, "module") {
            let path = maven_path(&dir, &module);
            let module_dir = if path.extension().is_some_and(|extension| extension == "xml") {
                path.parent().map(Path::to_path_buf).unwrap_or(path)
            } else {
                path
            };
            self.maven_module(&module_dir, java_level, seen);
        }
    }

    /// A Gradle build: its root project, every project its settings file
    /// includes, and every build it includes.
    fn gradle_build(&mut self, root: &Path, workspace: &Path, seen: &mut HashSet<PathBuf>) {
        let root = normalized(root);
        if !seen.insert(root.clone()) {
            return;
        }
        let root_level = level_of(&root);
        let settings = GRADLE_SETTINGS
            .iter()
            .find_map(|name| std::fs::read_to_string(root.join(name)).ok());
        if settings.is_some() {
            self.settings_dirs.push(root.clone());
        }
        let settings = settings.unwrap_or_default();
        let settings = settings_without_comments(&settings);
        if has_computed_include(&settings) {
            self.computed_includes.push(root.clone());
        }
        let root_name = root_project_name(&settings).unwrap_or_else(|| directory_name(&root));
        // Each project's directory and its name in the build.
        let mut dirs = vec![(root.clone(), root_name.clone())];
        let project_name =
            |project: &str| project.rsplit(':').next().unwrap_or_default().to_owned();
        let moved = moved_projects(&settings);
        for project in included(&settings, "include") {
            let dir = moved.iter().find(|(name, _)| *name == project).map_or_else(
                || root.join(project_path(&project)),
                |(_, dir)| root.join(dir),
            );
            dirs.push((dir, project_name(&project)));
        }
        for project in included(&settings, "includeFlat") {
            let dir = root.join("..").join(project_path(&project));
            dirs.push((dir, project_name(&project)));
        }
        for (dir, project) in dirs {
            let dir = normalized(&dir);
            if dir != root && !seen.insert(dir.clone()) {
                continue;
            }
            let name = if dir == root {
                root_name.clone()
            } else {
                directory_name(&dir)
            };
            self.modules.push(Module {
                name,
                roots: default_roots(&dir, None, None),
                build_file: custom_build_file(&settings, &dir, &project, &root_name),
                java_level: level_of(&dir).or(root_level),
                dir,
            });
        }
        for build in included(&settings, "includeBuild") {
            let included = normalized(&root.join(&build));
            if included.starts_with(workspace) {
                self.gradle_build(&included, workspace, seen);
            }
        }
    }
}

/// The top-most directories holding a `pom.xml`, and those holding a
/// Gradle settings or build file, searched separately as jdtls's Maven and
/// Gradle importers search: once a build is found, the directories below
/// it are its own to describe. A directory with both is Gradle's.
fn build_roots(workspace: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut maven = Vec::new();
    let mut gradle = Vec::new();
    find_roots(workspace, 0, &mut |dir| is_gradle(dir), &mut gradle);
    find_roots(
        workspace,
        0,
        &mut |dir| dir.join(POM).is_file() && !gradle.iter().any(|root| dir.starts_with(root)),
        &mut maven,
    );
    (maven, gradle)
}

fn is_gradle(dir: &Path) -> bool {
    GRADLE_SETTINGS
        .iter()
        .chain(GRADLE_BUILDS)
        .any(|name| dir.join(name).is_file())
}

fn find_roots(
    dir: &Path,
    depth: usize,
    is_root: &mut impl FnMut(&Path) -> bool,
    found: &mut Vec<PathBuf>,
) {
    if is_root(dir) {
        found.push(dir.to_path_buf());
        return;
    }
    if depth >= SEARCH_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut children: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            !name.starts_with('.') && !NOT_PROJECTS.contains(&name.as_ref())
        })
        .map(|entry| entry.path())
        .collect();
    children.sort();
    for child in children {
        find_roots(&child, depth + 1, is_root, found);
    }
}

/// The source roots of a module at `dir`: its language layouts' defaults,
/// with a Maven build's own main and test directories in place of
/// `src/main/java` and `src/test/java`.
fn default_roots(dir: &Path, main: Option<PathBuf>, test: Option<PathBuf>) -> Vec<SourceRoot> {
    let java = layout(Language::Java).source_roots();
    let mut roots: Vec<SourceRoot> = Vec::new();
    for language in [Language::Java, Language::Kotlin] {
        for root in layout(language).source_roots() {
            let replaced = match *root {
                "src/main/java" => main.clone(),
                "src/test/java" => test.clone(),
                _ => None,
            };
            let root_dir = replaced.unwrap_or_else(|| dir.join(root));
            if roots.iter().any(|known| known.dir == root_dir) {
                continue;
            }
            roots.push(SourceRoot {
                dir: root_dir,
                kotlin_only: !java.contains(root),
            });
        }
    }
    roots
}

/// The name of `dir`, the last part of its path.
fn directory_name(dir: &Path) -> String {
    dir.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// `text` without its first `<tag>…</tag>`.
fn without_xml_block(text: &str, tag: &str) -> String {
    let text = without_xml_comments(text);
    let Some((before, rest)) = text.split_once(&format!("<{tag}>")) else {
        return text;
    };
    match rest.split_once(&format!("</{tag}>")) {
        Some((_, after)) => format!("{before}{after}"),
        None => before.to_owned(),
    }
}

/// The `rootProject.name = "…"` of a Gradle settings file.
fn root_project_name(settings: &str) -> Option<String> {
    let (_, after) = settings.split_once("rootProject.name")?;
    let after = after.trim_start().strip_prefix('=')?.trim_start();
    let quote = after
        .chars()
        .next()
        .filter(|quote| matches!(quote, '"' | '\''))?;
    let name = after[1..].split(quote).next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

fn level_of(dir: &Path) -> Option<u32> {
    declared_java_version(dir).and_then(|level| level.parse().ok())
}

/// A path a `pom.xml` names, below the module's directory.
fn maven_path(dir: &Path, written: &str) -> PathBuf {
    let written = written.trim();
    let relative = ["${project.basedir}", "${basedir}"]
        .iter()
        .find_map(|prefix| written.strip_prefix(prefix))
        .map_or(written, |rest| rest.trim_start_matches(['/', '\\']));
    normalized(&dir.join(relative))
}

/// `dir` with its `.` and `..` resolved, without asking the disk.
fn normalized(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            other => resolved.push(other),
        }
    }
    resolved
}

/// The text of the first `<tag>…</tag>` of `text`.
fn xml_block(text: &str, tag: &str) -> Option<String> {
    xml_values(text, tag).into_iter().next()
}

fn xml_value(text: &str, tag: &str) -> Option<String> {
    xml_block(text, tag).filter(|value| !value.is_empty())
}

/// The text of every `<tag>…</tag>` of `text`, outside XML comments.
fn xml_values(text: &str, tag: &str) -> Vec<String> {
    let text = without_xml_comments(text);
    text.split(&format!("<{tag}>"))
        .skip(1)
        .filter_map(|rest| rest.split_once(&format!("</{tag}>")))
        .map(|(value, _)| value.trim().to_owned())
        .collect()
}

fn without_xml_comments(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        kept.push_str(&rest[..start]);
        rest = rest[start..]
            .find("-->")
            .map_or("", |end| &rest[start + end + 3..]);
    }
    kept.push_str(rest);
    kept
}

/// A Gradle settings file without its `//` and `/* */` comments.
fn settings_without_comments(text: &str) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(character) = characters.next() {
        if let Some(open) = quote {
            kept.push(character);
            if character == '\\' {
                kept.extend(characters.next());
            } else if character == open {
                quote = None;
            }
            continue;
        }
        match (character, characters.peek()) {
            ('"' | '\'', _) => {
                quote = Some(character);
                kept.push(character);
            }
            ('/', Some('/')) => {
                while characters.peek().is_some_and(|next| *next != '\n') {
                    characters.next();
                }
            }
            ('/', Some('*')) => {
                characters.next();
                let mut previous = ' ';
                for next in characters.by_ref() {
                    if previous == '*' && next == '/' {
                        break;
                    }
                    previous = next;
                }
            }
            _ => kept.push(character),
        }
    }
    kept
}

/// The names one kind of statement includes: `include(":app", ":lib")`,
/// `include ':app', ':lib'` and the same spread over lines.
fn included(settings: &str, keyword: &str) -> Vec<String> {
    statements(settings, keyword)
        .into_iter()
        .flat_map(string_literals)
        .collect()
}

/// Whether an `include` statement of a settings file has an argument that
/// is not a string literal (`include(*names)`, `include(x + "y")`).
fn has_computed_include(settings: &str) -> bool {
    statements(settings, "include").into_iter().any(|statement| {
        let mut quote: Option<char> = None;
        statement.chars().any(|c| match (quote, c) {
            (Some(open), c) if c == open => {
                quote = None;
                false
            }
            (Some(_), _) => false,
            (None, '"' | '\'') => {
                quote = Some(c);
                false
            }
            (None, c) => !(c.is_whitespace() || matches!(c, '(' | ')' | ',')),
        })
    })
}

/// Whether `dir` holds a Gradle settings file or a `pom.xml`, which makes
/// it a build of its own. The answer is cached in `cache`.
fn has_build_file(dir: &Path, cache: &mut HashMap<PathBuf, bool>) -> bool {
    if let Some(known) = cache.get(dir) {
        return *known;
    }
    let known = GRADLE_SETTINGS.iter().any(|name| dir.join(name).is_file())
        || dir.join(POM).is_file();
    cache.insert(dir.to_path_buf(), known);
    known
}

/// The text of each statement of one kind in a settings file:
/// `include(...)` up to its `)`, or the rest of its line or lines.
fn statements<'a>(settings: &'a str, keyword: &str) -> Vec<&'a str> {
    let mut texts = Vec::new();
    let mut from = 0;
    while let Some(found) = settings[from..].find(keyword) {
        let start = from + found;
        let end = start + keyword.len();
        from = end;
        let before = settings[..start].chars().next_back();
        let after = settings[end..].chars().next();
        let stands_alone = !before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.')
            && after.is_some_and(|c| c == '(' || c.is_whitespace());
        if !stands_alone {
            continue;
        }
        let rest = settings[end..].trim_start();
        let statement = if rest.starts_with('(') {
            rest.find(')').map_or(rest, |close| &rest[..close])
        } else {
            statement_on_its_lines(rest)
        };
        texts.push(statement);
    }
    texts
}

/// The text of a statement without parentheses: its line, and the lines
/// after it while each ends with a `,`.
fn statement_on_its_lines(rest: &str) -> &str {
    let mut end = 0;
    for line in rest.split_inclusive('\n') {
        end += line.len();
        if !line.trim_end().ends_with(',') {
            break;
        }
    }
    &rest[..end]
}

fn string_literals(text: &str) -> Vec<String> {
    let mut literals = Vec::new();
    let mut characters = text.char_indices();
    while let Some((start, character)) = characters.next() {
        if character != '"' && character != '\'' {
            continue;
        }
        let close = text[start + 1..].find(character);
        let Some(close) = close else {
            break;
        };
        literals.push(text[start + 1..start + 1 + close].to_owned());
        for _ in 0..close + 1 {
            characters.next();
        }
    }
    literals
}

/// `project(":lib").projectDir = file("libs/lib")`: the projects the
/// settings file moves, and where to.
fn moved_projects(settings: &str) -> Vec<(String, String)> {
    let mut moved = Vec::new();
    for statement in settings.split(['\n', ';']) {
        let Some((target, value)) = statement.split_once("projectDir") else {
            continue;
        };
        let Some(project) = target
            .split_once("project(")
            .and_then(|(_, rest)| string_literals(rest).into_iter().next())
        else {
            continue;
        };
        if let Some(dir) = string_literals(value).into_iter().next() {
            moved.push((project, dir));
        }
    }
    moved
}

/// The text of a Gradle module's build file.
fn build_text(module: &Module) -> Option<String> {
    let custom = module.build_file.iter().cloned();
    custom
        .chain(GRADLE_BUILDS.iter().map(|name| module.dir.join(name)))
        .find_map(|file| std::fs::read_to_string(file).ok())
}

/// The build file of the project `name` at `dir`, where the settings file
/// renames build files: `project(":lib").buildFileName = "lib.gradle"`, or
/// `rootProject.children.forEach { it.buildFileName = "${it.name}.gradle.kts" }`.
/// A name computed in a way not read here (`it.name.removePrefix("x-")`)
/// still finds the directory's only build script.
fn custom_build_file(settings: &str, dir: &Path, name: &str, root_name: &str) -> Option<PathBuf> {
    if !settings.contains("buildFileName") {
        return None;
    }
    for statement in settings.split(['\n', ';']) {
        let Some((target, value)) = statement.split_once("buildFileName") else {
            continue;
        };
        let only = target
            .split_once("project(")
            .and_then(|(_, rest)| string_literals(rest).into_iter().next());
        if only.is_some_and(|project| project.rsplit(':').next() != Some(name)) {
            continue;
        }
        let file = string_literals(value)
            .first()
            .and_then(|written| expanded(written, name, root_name))
            .map(|file| dir.join(file));
        if file.as_ref().is_some_and(|file| file.is_file()) {
            return file;
        }
    }
    if GRADLE_BUILDS.iter().any(|build| dir.join(build).is_file()) {
        return None;
    }
    let mut scripts = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            let file = path.file_name().and_then(|file| file.to_str());
            file.is_some_and(|file| {
                (file.ends_with(".gradle") || file.ends_with(".gradle.kts"))
                    && !GRADLE_SETTINGS.contains(&file)
            })
        });
    scripts.next().filter(|_| scripts.next().is_none())
}

/// A file name as a settings file writes it, with the project's name put
/// in: `${it.name}.gradle.kts`, `$name.gradle`, `it.name + ".gradle"`.
fn expanded(written: &str, name: &str, root_name: &str) -> Option<String> {
    if written.starts_with('.') {
        return Some(format!("{name}{written}"));
    }
    let mut parts = written.split('$');
    let mut file = parts.next()?.to_owned();
    for part in parts {
        let (variable, rest) = match part.strip_prefix('{') {
            Some(braced) => braced.split_once('}')?,
            None => part.split_at(
                part.find(|c: char| !c.is_alphanumeric())
                    .unwrap_or(part.len()),
            ),
        };
        if !variable.ends_with("name") && !variable.ends_with("Name") {
            return None;
        }
        let value = if variable.starts_with("rootProject") {
            root_name
        } else {
            name
        };
        file.push_str(value);
        file.push_str(rest);
    }
    Some(file)
}

/// One project a Gradle build file depends on.
struct Dependency {
    name: String,
    api: bool,
    /// Its configuration is one of a test source set (`testImplementation`,
    /// `integrationTestApi`, `testFixturesImplementation`).
    tests_only: bool,
}

/// The projects a Gradle build file depends on:
/// `implementation(project(":lib"))`, `api(projects.lib)`.
fn project_dependencies(build: &str) -> Vec<Dependency> {
    let build = settings_without_comments(build);
    let mut found = Vec::new();
    for line in build.lines() {
        // `api(project(":lib"))`: the words before the project, without
        // the parentheses, end in `api`.
        let is_api = |before: &str| before.trim_end_matches(['(', ' ']).ends_with("api");
        // The configuration is the first word of the line, or the one
        // after `dependencies {`.
        let tests_only = line
            .split(|c: char| !c.is_alphanumeric())
            .find(|word| !word.is_empty() && *word != "dependencies")
            .is_some_and(|word| word.starts_with("test") || word.contains("Test"));
        let dependency = |name: String, api: bool| Dependency { name, api, tests_only };
        let mut rest = line;
        while let Some(at) = rest.find("project(") {
            let api = is_api(&line[..line.len() - rest.len() + at]);
            let after = &rest[at + "project(".len()..];
            if let Some(name) = string_literals(after).into_iter().next() {
                found.push(dependency(name, api));
            }
            rest = after;
        }
        let mut rest = line;
        while let Some(at) = rest.find("projects.") {
            let api = is_api(&line[..line.len() - rest.len() + at]);
            let before = rest[..at].chars().next_back();
            let after = &rest[at + "projects.".len()..];
            rest = after;
            if before.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.') {
                continue;
            }
            let name: String = after
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
                .collect();
            if !name.is_empty() {
                found.push(dependency(name, api));
            }
        }
    }
    found
}

/// The directory of an included project, below its build's root:
/// `:services:api` is `services/api`.
fn project_path(name: &str) -> PathBuf {
    name.trim_start_matches(':').split(':').collect()
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod tests;
