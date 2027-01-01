//! What the server knows: the open files, each parsed once, the
//! workspace's other source files as they are on disk, where the workspace
//! is, and the sources of its libraries ([`library`]).
//!
//! Where a language keeps its sources and what a library file of it
//! declares is behind [`SourceLayout`], implemented in `java` and `kotlin`.

pub mod java;
pub mod kotlin;
pub mod library;
pub mod project;
pub mod words;

use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, OnceLock, RwLock};

use dashmap::DashMap;
use tower_lsp::lsp_types::{Location, Position, Range, SymbolInformation, SymbolKind, Url};

use crate::dependency_sync::ReportedModule;
use crate::feature::query;
use crate::feature::semantic::{FileView, Snapshot, types_of};
use crate::language::Language;
use crate::parser::{Kind, Syn, Syntax, syntax};
use library::Libraries;
use project::Projects;

/// Where a language keeps its sources.
pub trait SourceLayout: Send + Sync {
    /// The directories a source tree is rooted at: a file's package is the
    /// path below one of these.
    fn source_roots(&self) -> &'static [&'static str];

    /// Whether a file in a directory that its Gradle build does not include
    /// ([`project::Projects::outside_build`]) sees no other module.
    fn loses_modules_outside_build(&self) -> bool {
        false
    }
    /// Whether the references of a file of this language leave out the
    /// workspace files in another build ([`project::Projects::in_other_build`]).
    fn loses_uses_in_other_build(&self) -> bool {
        false
    }
    /// The types a source file of a library declares, by its file name and,
    /// where [`Self::reads_library_text`], its text.
    fn library_types(&self, file_stem: &str, text: &str) -> Vec<String>;
    /// Whether [`Self::library_types`] needs the file's text.
    fn reads_library_text(&self) -> bool;
    /// The package a source file of a library declares, by its path in
    /// the jar and, where [`Self::reads_library_text`], its text.
    fn library_package(&self, entry: &str, text: &str) -> String;
    /// The top-level functions a source file of a library declares.
    fn library_functions(&self, _text: &str) -> Vec<String> {
        Vec::new()
    }
    /// The top-level type aliases a source file of a library declares.
    fn library_type_aliases(&self, _text: &str) -> Vec<String> {
        Vec::new()
    }
}

/// The source layout of a language.
pub fn layout(language: Language) -> &'static dyn SourceLayout {
    match language {
        Language::Java => &java::Java,
        Language::Kotlin => &kotlin::Kotlin,
    }
}

/// How many library files one type name may bring in, and how many rounds
/// of supertypes are followed from them.
const FILES_PER_NAME: usize = 4;
const SUPERTYPE_ROUNDS: usize = 4;

/// Directories never searched for sources: version control, IDE state and
/// build output.
pub const NOT_SOURCES: &[&str] = &[
    ".git",
    ".gradle",
    ".idea",
    ".kotlin",
    "build",
    "target",
    "out",
    "node_modules",
];

/// Calls `visit` with every file below `root`, skipping [`NOT_SOURCES`] and
/// hidden directories, until it breaks.
pub fn walk_sources(root: &Path, mut visit: impl FnMut(&Path) -> ControlFlow<()>) {
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if file_type.is_dir() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if !NOT_SOURCES.contains(&name.as_str()) && !name.starts_with('.') {
                    pending.push(path);
                }
            } else if file_type.is_file() && visit(&path).is_break() {
                return;
            }
        }
    }
}

/// An open file, parsed when it is opened or changed.
pub struct Document {
    pub language: Language,
    pub text: Arc<String>,
    pub tree: Arc<Syn>,
    /// The names the file declares, listed the first time they are asked.
    declared: OnceLock<Vec<String>>,
}

pub struct Indexer {
    /// Whether the root was given and no scan may change it (the tests pin
    /// it at a directory that does not exist).
    pub workspace_pinned: AtomicBool,
    pub workspace_root: OnceLock<PathBuf>,
    documents: DashMap<Url, Document>,
    /// The version the client sent with each open file (`didOpen` and
    /// `didChange`). Kept apart from `Document` so that `open` and `change`
    /// keep their signatures.
    versions: DashMap<Url, i32>,
    /// The workspace's source files as they are on disk: what the server
    /// knows of a file no editor has open. Read once the workspace root is
    /// known ([`Self::read_workspace`]), again for each file the client says
    /// changed ([`Self::reread`]).
    on_disk: DashMap<Url, Document>,
    /// The workspace's builds and their modules, once read
    /// ([`Self::read_projects`]).
    projects: RwLock<Projects>,
    /// What the build tool last said of its projects' source roots.
    reported: RwLock<Vec<ReportedModule>>,
    /// Each module's directory → the library jars its main source set does
    /// not have: those only its test classpaths bring.
    test_only: RwLock<HashMap<PathBuf, Arc<HashSet<PathBuf>>>>,
    pub libraries: Arc<Libraries>,
}

impl Default for Indexer {
    fn default() -> Self {
        Self::new()
    }
}

impl Indexer {
    pub fn new() -> Self {
        Self {
            workspace_pinned: AtomicBool::new(false),
            workspace_root: OnceLock::new(),
            documents: DashMap::new(),
            versions: DashMap::new(),
            on_disk: DashMap::new(),
            projects: RwLock::new(Projects::default()),
            reported: RwLock::new(Vec::new()),
            test_only: RwLock::new(HashMap::new()),
            libraries: Arc::new(Libraries::default()),
        }
    }

    pub fn syntax(&self, language: Language) -> &'static dyn Syntax {
        syntax(language)
    }

    pub fn open(&self, uri: Url, text: String, language: Language) {
        self.documents.insert(uri, Document::parsed(text, language));
    }

    /// Reads every source file below the workspace root, as the build
    /// would compile it: a name the editor has not opened still resolves.
    /// Returns how many files were read; a root that is not a directory on
    /// disk has none.
    pub fn read_workspace(&self) -> usize {
        let Some(root) = self.workspace_root.get().filter(|root| root.is_dir()) else {
            return 0;
        };
        let mut files = Vec::new();
        walk_sources(root, |path| {
            if path.to_str().and_then(Language::of_path).is_some() {
                files.extend(Url::from_file_path(path).ok());
            }
            ControlFlow::Continue(())
        });
        // Parsing is most of the time: one share of the files per core.
        let threads = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
        let share = files.len().div_ceil(threads).max(1);
        std::thread::scope(|scope| {
            let readers: Vec<_> = files
                .chunks(share)
                .map(|chunk| scope.spawn(|| chunk.iter().filter(|uri| self.reread(uri)).count()))
                .collect();
            readers
                .into_iter()
                .map(|reader| reader.join().unwrap_or(0))
                .sum()
        })
    }

    /// Lists what every workspace file declares, ahead of the first rename
    /// that asks ([`Self::is_declared`]): that list is a parse of its own.
    pub fn list_declared_names(&self) {
        for document in self.on_disk.iter() {
            document
                .declared
                .get_or_init(|| syntax(document.language).declared_names(&document.text));
        }
    }

    /// Reads one source file of the workspace again, or forgets it where
    /// it is gone. Returns whether the file is a source file and is there.
    pub fn reread(&self, uri: &Url) -> bool {
        let Ok(path) = uri.to_file_path() else {
            return false;
        };
        let language = path.to_str().and_then(Language::of_path);
        let text = language.and_then(|_| std::fs::read_to_string(&path).ok());
        match language.zip(text) {
            Some((language, text)) => {
                self.on_disk
                    .insert(uri.clone(), Document::parsed(text, language));
                true
            }
            None => {
                self.on_disk.remove(uri);
                false
            }
        }
    }

    /// Reads the workspace's builds again: every Maven and Gradle build in
    /// it, each module's source roots and Java level (`<release>11</release>`,
    /// `sourceCompatibility = 1.8`), and what the build tool last said of
    /// them ([`Self::apply_reported`]).
    pub fn read_projects(&self) {
        let Some(root) = self.workspace_root.get() else {
            return;
        };
        let mut projects = Projects::discover(root);
        if let Ok(reported) = self.reported.read() {
            projects.apply_reported(&reported);
        }
        if let Ok(mut known) = self.projects.write() {
            *known = projects;
        }
    }

    /// What the build tool said of its projects' source roots, which wins
    /// over what their build files suggest.
    pub(crate) fn apply_reported(&self, modules: &[ReportedModule]) {
        if let Ok(mut reported) = self.reported.write() {
            *reported = modules.to_vec();
        }
        self.read_projects();
    }

    /// The Java source level of the module a file is in, where its build
    /// names one or inherits one.
    pub fn java_level_of(&self, uri: &Url) -> Option<u32> {
        let path = uri.to_file_path().ok()?;
        self.projects.read().ok()?.java_level_of(&path)
    }

    /// What jdtls calls the project a file is in (its Maven `artifactId`, …),
    /// as a hover's `Source:` line names it.
    pub fn project_name_of(&self, uri: &Url) -> Option<String> {
        let path = uri.to_file_path().ok()?;
        let projects = self.projects.read().ok()?;
        if let Some(module) = projects.module_of(&path) {
            return Some(module.name.clone());
        }
        Some(
            Projects::single(self.workspace_root.get()?)
                .modules
                .remove(0)
                .name,
        )
    }

    /// The project a file is in as jdtls's links to the JDK name it
    /// ([`crate::feature::semantic::LinkProject`]).
    pub fn link_project_of(&self, uri: &Url) -> Option<crate::feature::semantic::LinkProject> {
        let path = uri.to_file_path().ok()?;
        let projects = self.projects.read().ok()?;
        let module = match projects.module_of(&path) {
            Some(module) => module.clone(),
            None => Projects::single(self.workspace_root.get()?)
                .modules
                .remove(0),
        };
        let maven = module.dir.join("pom.xml").is_file();
        Some(crate::feature::semantic::LinkProject::new(
            module.name,
            maven,
            module.dir,
            module.java_level,
        ))
    }

    /// The Java level the module a file is in compiles with (the lowest
    /// its build names), as Eclipse takes it.
    pub fn compiler_level_of(&self, uri: &Url) -> Option<u32> {
        let path = uri.to_file_path().ok()?;
        self.projects.read().ok()?.compiler_level_of(&path)
    }

    pub fn change(&self, uri: &Url, text: String) {
        if let Some(mut document) = self.documents.get_mut(uri) {
            *document = Document::parsed(text, document.language);
        }
    }

    pub fn close(&self, uri: &Url) {
        self.documents.remove(uri);
        self.versions.remove(uri);
    }

    /// Keeps the version the client sent for the open file `uri`.
    pub fn set_version(&self, uri: &Url, version: i32) {
        self.versions.insert(uri.clone(), version);
    }

    /// The version the client last sent for `uri`. `None` when the editor
    /// does not have the file open.
    pub fn version(&self, uri: &Url) -> Option<i32> {
        if !self.documents.contains_key(uri) {
            return None;
        }
        self.versions.get(uri).map(|version| *version)
    }

    /// The files an editor has open.
    pub fn open_uris(&self) -> Vec<Url> {
        self.documents
            .iter()
            .map(|document| document.key().clone())
            .collect()
    }

    pub fn text(&self, uri: &Url) -> Option<String> {
        self.documents
            .get(uri)
            .map(|document| document.text.as_str().to_owned())
    }

    pub fn language(&self, uri: &Url) -> Option<Language> {
        self.documents.get(uri).map(|document| document.language)
    }

    /// The path of `uri` below the workspace root, `/`-separated.
    pub fn relative_path(&self, uri: &Url) -> Option<String> {
        let root = self.workspace_root.get()?;
        let path = uri.to_file_path().ok()?;
        let below = path.strip_prefix(root).ok()?;
        Some(below.to_string_lossy().replace('\\', "/"))
    }

    /// The package a file's path says it is in: the directories below a
    /// source root of its language, dotted. `None` where the path names no
    /// package — no source root above it, nothing below it, or a directory
    /// that is not an identifier.
    pub fn package_of_path(&self, uri: &Url) -> Option<String> {
        dotted_directories(&self.below_source_root(uri)?)
    }

    /// Whether a file sits below one of its language's source roots, the
    /// default package included: the files a build compiles.
    pub fn on_source_root(&self, uri: &Url) -> bool {
        self.below_source_root(uri).is_some()
    }

    /// Where a file that no source root holds is: `Some(Some(project))` in
    /// a project of the workspace that does not compile it, `Some(None)`
    /// outside the workspace (a file jdtls puts in its default project).
    /// `None` for a file a source root holds, a file of the workspace no
    /// project covers (jdtls then reads it as a project of its own, which
    /// this does not follow), and where there is no workspace to judge by.
    pub fn off_classpath(&self, uri: &Url) -> Option<Option<String>> {
        if self.on_source_root(uri) {
            return None;
        }
        let root = self.workspace_root.get()?;
        let path = uri.to_file_path().ok()?;
        let projects = self.projects.read().ok()?;
        let unread;
        let projects = if projects.modules.is_empty() {
            unread = Projects::single(root);
            &unread
        } else {
            &*projects
        };
        match projects.module_of(&path) {
            Some(module) => Some(Some(module.name.clone())),
            None if !path.starts_with(root) => Some(None),
            None => None,
        }
    }

    /// The path of a file below the source root of its module it sits in.
    /// Before the builds are read, the workspace is one module.
    fn below_source_root(&self, uri: &Url) -> Option<String> {
        let path = uri.to_file_path().ok()?;
        let language = self
            .language(uri)
            .or_else(|| path.to_str().and_then(Language::of_path))?;
        let projects = self.projects.read().ok()?;
        let unread;
        let projects = if projects.modules.is_empty() {
            unread = Projects::single(self.workspace_root.get()?);
            &unread
        } else {
            &*projects
        };
        let root = projects.source_root_of(&path, language)?;
        let below = path.strip_prefix(root).ok()?;
        Some(below.to_string_lossy().replace('\\', "/"))
    }

    /// The package a file's folder stands for: the one its source root
    /// says, or else the folders below the workspace root.
    pub fn implied_package(&self, uri: &Url) -> Option<String> {
        if let Some(package) = self.package_of_path(uri) {
            return Some(package);
        }
        dotted_directories(&self.relative_path(uri)?)
    }
}

impl Document {
    fn parsed(text: String, language: Language) -> Self {
        let tree = syntax(language).tree(&text);
        Self {
            language,
            text: Arc::new(text),
            tree: Arc::new(tree),
            declared: OnceLock::new(),
        }
    }

    /// Whether the file declares `name`. A file that does not spell the
    /// name is not read for it.
    fn declares(&self, name: &str) -> bool {
        self.text.contains(name)
            && self
                .declared
                .get_or_init(|| syntax(self.language).declared_names(&self.text))
                .iter()
                .any(|declared| declared == name)
    }

    fn view(&self, uri: &Url) -> FileView {
        FileView {
            uri: uri.clone(),
            language: self.language,
            text: self.text.clone(),
            tree: self.tree.clone(),
            library: false,
        }
    }
}

/// `com/demo/Main.java` as `com.demo`; `None` where a directory is not an
/// identifier or there is none.
fn dotted_directories(path: &str) -> Option<String> {
    let directories = Path::new(path).parent()?;
    let segments: Vec<&str> = directories
        .to_str()?
        .split('/')
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.is_empty() || !segments.iter().all(|segment| is_identifier(segment)) {
        return None;
    }
    Some(segments.join("."))
}

fn is_identifier(word: &str) -> bool {
    let mut characters = word.chars();
    characters
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_' || first == '$')
        && characters
            .all(|character| character.is_alphanumeric() || character == '_' || character == '$')
}

impl Indexer {
    /// Every open file, and the library files they name: what the semantic
    /// layer reads.
    pub fn snapshot(&self) -> Snapshot {
        let mut files: Vec<FileView> = self
            .documents
            .iter()
            .map(|document| document.view(document.key()))
            .collect();
        // The library files the open ones name are read up front; what a
        // file on disk names is read when an answer needs it.
        let libraries = self.library_files_named_by(&files);
        files.extend(
            self.closed_documents()
                .map(|document| document.view(document.key())),
        );
        files.extend(libraries);
        Snapshot::new(files).reading(Some(Arc::clone(&self.libraries)))
    }

    /// Whether the file at `uri` sees no source and no library of a module:
    /// the Kotlin LSP gives a directory that the build does not include no
    /// dependencies, only the standard library.
    pub fn sees_no_module(&self, uri: &Url) -> bool {
        self.language(uri)
            .is_some_and(|language| layout(language).loses_modules_outside_build())
            && self.outside_build(uri)
    }

    /// Says which library jars each module's main source set does not have
    /// ([`crate::dependency_sync::DependencyManifest::test_only_jars`]).
    pub fn set_test_only_libraries(&self, test_only: HashMap<PathBuf, HashSet<PathBuf>>) {
        if let Ok(mut known) = self.test_only.write() {
            *known = test_only
                .into_iter()
                .map(|(module, jars)| (module, Arc::new(jars)))
                .collect();
        }
    }

    /// The library jars the file at `path` does not have: it is in the
    /// main source set (`<module>/src/main/`) of a module, and a library
    /// only the module's tests use is not on its classpath. A test file
    /// has them all.
    fn hidden_libraries(&self, path: &Path) -> Option<Arc<HashSet<PathBuf>>> {
        let projects = self.projects.read().ok()?;
        let module = projects.module_of(path)?;
        if !path.starts_with(module.dir.join("src").join("main")) {
            return None;
        }
        self.test_only
            .read()
            .ok()?
            .get(&module.dir)
            .filter(|jars| !jars.is_empty())
            .cloned()
    }

    /// [`Self::snapshot`] for the references of the file at `uri`. Where the
    /// file's language drops other builds, the workspace files in another
    /// build are left out, unless `uri` is in another build itself. Each
    /// directory is checked once per call.
    pub fn snapshot_for_references(&self, uri: &Url) -> Snapshot {
        let mut snapshot = self.snapshot();
        let Some(language) = self.language(uri) else {
            return snapshot;
        };
        if !layout(language).loses_uses_in_other_build() {
            return snapshot;
        }
        let (Ok(from), Ok(projects)) = (uri.to_file_path(), self.projects.read()) else {
            return snapshot;
        };
        let mut nested = HashMap::new();
        if projects.in_other_build(&from, &mut nested) {
            return snapshot;
        }
        snapshot.files.retain(|file| {
            file.library
                || file
                    .uri
                    .to_file_path()
                    .map_or(true, |path| !projects.in_other_build(&path, &mut nested))
        });
        snapshot
    }

    /// [`Self::snapshot`] with the workspace files that `uri` can see.
    pub fn snapshot_for(&self, uri: &Url) -> Snapshot {
        let mut snapshot = self.snapshot();
        if let Some(hidden) = uri
            .to_file_path()
            .ok()
            .and_then(|path| self.hidden_libraries(&path))
        {
            snapshot = snapshot.reading(Some(Arc::new(self.libraries.hiding(hidden))));
        }
        if self.sees_no_module(uri) {
            snapshot
                .files
                .retain(|file| file.library || file.uri == *uri || self.outside_build(&file.uri));
        } else if self.language(uri) == Some(Language::Kotlin) {
            // The Kotlin LSP gives a file the sources of its own module and
            // of the modules its build file names, not of every module.
            if let (Ok(from), Ok(projects)) = (uri.to_file_path(), self.projects.read()) {
                snapshot.files.retain(|file| {
                    file.library
                        || file.uri == *uri
                        || file
                            .uri
                            .to_file_path()
                            .map_or(true, |path| projects.sees(&from, &path))
                });
            }
        }
        snapshot
    }

    /// Whether `target` is in a library that a file which sees no module
    /// does not have: any but the JDK and the Kotlin standard library.
    pub fn is_module_library(&self, target: &Url) -> bool {
        self.libraries.file_at(target).is_some_and(|file| {
            file.jar.file_name().is_some_and(|name| {
                let name = name.to_string_lossy();
                name != "src.zip" && !name.starts_with("kotlin-stdlib")
            })
        })
    }

    fn outside_build(&self, uri: &Url) -> bool {
        let Ok(path) = uri.to_file_path() else {
            return false;
        };
        self.projects
            .read()
            .is_ok_and(|projects| projects.outside_build(&path))
    }

    /// The library files that declare a type the workspace files name, and
    /// the supertypes of those, a few levels up. A type the workspace
    /// declares itself is not looked for.
    fn library_files_named_by(&self, workspace: &[FileView]) -> Vec<FileView> {
        let declared: HashSet<&str> = workspace
            .iter()
            .flat_map(|file| types_of(file).into_iter().map(|(name, _)| name))
            .collect();
        let mut wanted: Vec<(String, Language)> = workspace
            .iter()
            .flat_map(|file| {
                type_names(&file.tree, false)
                    .into_iter()
                    .map(|name| (name, file.language))
            })
            .filter(|(name, _)| !declared.contains(name.as_str()))
            .collect();
        let mut seen_names: HashSet<(String, Language)> = HashSet::new();
        let mut loaded: Vec<FileView> = Vec::new();
        let mut loaded_uris: HashSet<Url> = HashSet::new();
        for _ in 0..=SUPERTYPE_ROUNDS {
            let mut next = Vec::new();
            for (name, language) in wanted.drain(..) {
                if !seen_names.insert((name.clone(), language)) {
                    continue;
                }
                // The files of the naming file's language first: a Java
                // `String` is `java.lang`'s, a Kotlin one `kotlin`'s.
                let mut declaring = self.libraries.declaring(&name);
                declaring.sort_by_key(|file| (file.language != language, file.rank));
                for file in declaring.iter().take(FILES_PER_NAME) {
                    let Some(library) = self.libraries.load(file) else {
                        continue;
                    };
                    if !loaded_uris.insert(library.uri.clone()) {
                        continue;
                    }
                    next.extend(
                        library
                            .supertypes
                            .iter()
                            .map(|name| (name.clone(), library.language)),
                    );
                    loaded.push(FileView {
                        uri: library.uri.clone(),
                        language: library.language,
                        text: library.text.clone(),
                        tree: library.tree.clone(),
                        library: true,
                    });
                }
            }
            if next.is_empty() {
                break;
            }
            wanted = next;
        }
        loaded
    }
}

/// The type names a tree writes: every type name and imported name of a
/// workspace file, only the supertypes of a library file.
pub(crate) fn type_names(tree: &Syn, supertypes_only: bool) -> Vec<String> {
    let mut names = Vec::new();
    let mut add = |name: &str| {
        let last = name.rsplit('.').next().unwrap_or(name).trim();
        let starts_upper = last.chars().next().is_some_and(char::is_uppercase);
        if starts_upper && !names.iter().any(|known: &String| known == last) {
            names.push(last.to_owned());
        }
    };
    if supertypes_only {
        for node in tree.walk() {
            let is_list = matches!(
                node.kind.as_str(),
                "superclass" | "super_interfaces" | "extends_interfaces"
            );
            if is_list {
                for named in node.walk() {
                    if named.kind == "type_identifier" {
                        add(&named.text);
                    }
                }
            }
        }
        return names;
    }
    for node in tree.walk() {
        match node.kind.as_str() {
            "type_identifier" | "identifier" => add(&node.text),
            "import_declaration" => {
                let written = node.text.trim_start_matches("import").trim();
                add(written.trim_end_matches(';').trim());
            }
            _ => {}
        }
    }
    names
}

impl Indexer {
    /// The files on disk no editor has open: an open file's text is the
    /// editor's.
    fn closed_documents(
        &self,
    ) -> impl Iterator<Item = dashmap::mapref::multiple::RefMulti<'_, Url, Document>> {
        self.on_disk
            .iter()
            .filter(|document| !self.documents.contains_key(document.key()))
    }

    /// Every source file of the workspace: the open ones, then the others
    /// as they are on disk.
    fn workspace_documents(&self) -> Vec<(Url, Language, Arc<String>)> {
        self.documents
            .iter()
            .chain(self.closed_documents())
            .map(|document| {
                (
                    document.key().clone(),
                    document.language,
                    document.text.clone(),
                )
            })
            .collect()
    }

    /// Every source file of the workspace, parsed: the open ones as the
    /// editor has them, the others as they are on disk.
    pub fn workspace_files(&self) -> Vec<FileView> {
        self.documents
            .iter()
            .chain(self.closed_documents())
            .map(|document| document.view(document.key()))
            .collect()
    }

    /// One source file of the workspace, the editor's text if it is open.
    pub fn workspace_file(&self, uri: &Url) -> Option<FileView> {
        self.documents
            .get(uri)
            .map(|document| document.view(uri))
            .or_else(|| self.on_disk.get(uri).map(|document| document.view(uri)))
    }

    /// Whether any source file of the workspace declares `name`: a name no
    /// source of the workspace declares belongs to a library, and is not
    /// the workspace's to rename.
    pub fn is_declared(&self, name: &str) -> bool {
        self.documents
            .iter()
            .chain(self.closed_documents())
            .any(|document| document.declares(name))
    }

    /// Every type of every source file of the workspace whose name the
    /// query matches.
    pub fn types_matching(&self, query: &str) -> Vec<SymbolInformation> {
        let mut found = Vec::new();
        for (uri, language, text) in self.workspace_documents() {
            let outline = syntax(language).outline(&text);
            let members = syntax(language).lists_members_in_workspace_symbols();
            let is_type = |entry: &crate::parser::Outline| {
                matches!(
                    entry.kind,
                    Kind::Class | Kind::Interface | Kind::Enum | Kind::Object
                )
            };
            let package = syntax(language).package(&text);
            for entry in &outline {
                // A Kotlin property is also found by the accessor a Java file
                // calls it by (`getMailboxName`).
                let named = query::matches(query, &entry.name)
                    || (matches!(entry.kind, Kind::Property | Kind::Variable) && {
                        let (getter, setter) = crate::interop::accessor_method_names(&entry.name);
                        query::matches(query, &getter) || query::matches(query, &setter)
                    });
                if !(is_type(entry) || members) || !named {
                    continue;
                }
                let mut symbol = located(uri.clone(), entry);
                // jdtls names where a type is: its package, and the types
                // it is nested in (`org.demo.Outer`); the Kotlin LSP the same.
                {
                    let mut outer: Vec<&crate::parser::Outline> = outline
                        .iter()
                        .filter(|other| {
                            is_type(other)
                                && other.start <= entry.start
                                && entry.end <= other.end
                                && (other.start, other.end) != (entry.start, entry.end)
                        })
                        .collect();
                    outer.sort_by_key(|other| other.start);
                    let names = package
                        .iter()
                        .cloned()
                        .chain(outer.iter().map(|other| other.name.clone()))
                        .collect::<Vec<_>>();
                    symbol.container_name = Some(names.join("."));
                }
                found.push(symbol);
            }
        }
        // In the order of the files, not the one the workspace was read in.
        found.sort_by(|left, right| {
            (left.location.uri.as_str(), left.location.range.start.line)
                .cmp(&(right.location.uri.as_str(), right.location.range.start.line))
        });
        found
    }
}

#[allow(deprecated)]
fn located(uri: Url, entry: &crate::parser::Outline) -> SymbolInformation {
    let start = Position {
        line: entry.selection.line,
        character: entry.selection.column,
    };
    // The name's own range, as jdtls and the Kotlin LSP give it.
    let end = Position {
        line: start.line,
        character: start.character + entry.name.encode_utf16().count() as u32,
    };
    SymbolInformation {
        name: entry.name.clone(),
        kind: match entry.kind {
            Kind::Interface => SymbolKind::INTERFACE,
            Kind::Enum => SymbolKind::ENUM,
            Kind::EnumMember => SymbolKind::ENUM_MEMBER,
            Kind::Field => SymbolKind::FIELD,
            Kind::Constant => SymbolKind::CONSTANT,
            Kind::Method => SymbolKind::METHOD,
            Kind::Constructor => SymbolKind::CONSTRUCTOR,
            Kind::Property => SymbolKind::PROPERTY,
            Kind::Variable => SymbolKind::VARIABLE,
            Kind::Function => SymbolKind::FUNCTION,
            Kind::Object => SymbolKind::OBJECT,
            Kind::Class => SymbolKind::CLASS,
        },
        tags: None,
        deprecated: None,
        location: Location {
            uri,
            range: Range { start, end },
        },
        container_name: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_workspace_is_read_from_disk_and_an_open_file_is_the_editors() {
        let directory = tempfile::tempdir().unwrap();
        let sources = directory.path().join("src/main/java/com/demo");
        std::fs::create_dir_all(&sources).unwrap();
        std::fs::create_dir_all(directory.path().join("target/classes")).unwrap();
        std::fs::write(sources.join("Greeter.java"), "class Greeter {}").unwrap();
        std::fs::write(sources.join("notes.txt"), "not a source").unwrap();
        std::fs::write(directory.path().join("target/classes/Built.java"), "").unwrap();
        let indexer = Indexer::new();
        indexer
            .workspace_root
            .set(directory.path().to_owned())
            .unwrap();
        assert_eq!(
            indexer.read_workspace(),
            1,
            "build output and other files are not read"
        );

        let uri = Url::from_file_path(sources.join("Greeter.java")).unwrap();
        indexer.open(
            uri.clone(),
            "class Greeter { int edited; }".to_owned(),
            Language::Java,
        );
        let snapshot = indexer.snapshot();
        let greeters: Vec<_> = snapshot
            .files
            .iter()
            .filter(|file| file.uri == uri)
            .collect();
        assert_eq!(greeters.len(), 1, "an open file is in the snapshot once");
        assert!(
            greeters[0].text.contains("edited"),
            "with the editor's text"
        );

        std::fs::remove_file(sources.join("Greeter.java")).unwrap();
        indexer.close(&uri);
        assert!(!indexer.reread(&uri));
        assert!(indexer.snapshot().files.iter().all(|file| file.uri != uri));
    }

    #[test]
    fn a_main_file_does_not_see_a_library_only_its_tests_have() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        std::fs::write(root.join("settings.gradle.kts"), "include(\"lib\")").unwrap();
        let module = root.join("lib");
        std::fs::create_dir_all(module.join("src/main/kotlin")).unwrap();
        std::fs::write(module.join("build.gradle.kts"), "").unwrap();
        let indexer = Indexer::new();
        *indexer.projects.write().unwrap() = Projects::discover(root);
        let jar = module.join("kotest-sources.jar");
        indexer.set_test_only_libraries(HashMap::from([(
            module.clone(),
            HashSet::from([jar.clone()]),
        )]));
        let hidden = |path: &str| indexer.hidden_libraries(&module.join(path));
        assert_eq!(
            hidden("src/main/kotlin/A.kt").as_deref(),
            Some(&HashSet::from([jar]))
        );
        assert!(hidden("src/test/kotlin/A.kt").is_none(), "a test file has both");
        assert!(hidden("src/integrationTest/kotlin/A.kt").is_none());
    }

    #[test]
    fn a_package_is_the_directories_below_a_source_root() {
        let indexer = Indexer::new();
        indexer.workspace_root.set(PathBuf::from("/root")).unwrap();
        let package = |path: &str| {
            indexer.package_of_path(&Url::parse(&format!("file:///root/{path}")).unwrap())
        };
        assert_eq!(
            package("src/main/java/com/demo/Main.java").as_deref(),
            Some("com.demo")
        );
        assert_eq!(
            package("src/main/kotlin/com/demo/Main.kt").as_deref(),
            Some("com.demo")
        );
        assert_eq!(package("src/main/kotlin/com/demo/Main.java"), None);
        assert_eq!(package("src/main/java/Main.java"), None);
        assert_eq!(package("src/main/java/com/my-demo/Main.java"), None);
        assert_eq!(package("com/demo/Main.java"), None);
    }

    #[test]
    fn a_type_of_a_library_resolves_into_its_sources_jar() {
        let directory = tempfile::tempdir().unwrap();
        let jar = library::tests::jar(
            directory.path(),
            &[
                (
                    "com/acme/Greeter.java",
                    "package com.acme;\n\npublic class Greeter extends Base {\n    public String greet() {\n        return \"\";\n    }\n}\n",
                ),
                (
                    "com/acme/Base.java",
                    "package com.acme;\n\npublic class Base {\n    public void close() {\n    }\n}\n",
                ),
                (
                    "com/acme/Unused.java",
                    "package com.acme;\n\npublic class Unused {\n}\n",
                ),
            ],
        );
        let mut indexer = Indexer::new();
        indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("sources")));
        indexer.libraries.replace(&[jar]);
        let main = Url::parse("file:///work/src/main/java/com/demo/Main.java").unwrap();
        indexer.open(
            main.clone(),
            "package com.demo;\n\nimport com.acme.Greeter;\n\nclass Main {\n    void run(Greeter greeter) {\n        greeter.close();\n    }\n}\n".to_owned(),
            Language::Java,
        );
        let snapshot = indexer.snapshot();
        let libraries: Vec<&str> = snapshot
            .files
            .iter()
            .filter(|file| file.library)
            .map(|file| file.uri.path().rsplit('/').next().unwrap())
            .collect();
        assert_eq!(libraries, vec!["Greeter.java", "Base.java"]);
        let found = snapshot
            .declaration_at(
                &main,
                crate::parser::Position {
                    line: 6,
                    column: 18,
                },
            )
            .unwrap();
        assert!(found.file.library);
        assert!(found.file.uri.to_file_path().unwrap().is_file());
        assert_eq!(found.name.text, "close");
        assert_eq!(found.name.start.line, 3);
    }

    #[test]
    fn a_constructor_call_of_an_expect_class_goes_to_its_actual_typealias() {
        let directory = tempfile::tempdir().unwrap();
        let stdlib = library::tests::jar_named(
            directory.path(),
            "kotlin-stdlib-2.2.20-sources.jar",
            &[
                (
                    "commonMain/kotlin/ExceptionsH.kt",
                    "package kotlin\npublic expect open class Boom : RuntimeException {\n    constructor()\n    constructor(message: String?)\n}\n",
                ),
                (
                    "jvmMain/kotlin/TypeAliases.kt",
                    "package kotlin\npublic actual typealias Boom = java.lang.Boom\n",
                ),
            ],
        );
        let mut indexer = Indexer::new();
        indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("sources")));
        indexer.libraries.replace(&[stdlib]);
        let path = "src/main/kotlin/Main.kt";
        let uri = Url::parse(&format!("file:///work/{path}")).unwrap();
        indexer.open(
            uri.clone(),
            "fun f() = Boom(\"x\")\nfun g(b: Boom) {}\n".to_owned(),
            Language::of_path(path).unwrap(),
        );
        let snapshot = indexer.snapshot();
        // A call `Boom("x")` names the classifier, so the alias answers.
        let call = snapshot
            .definition_at(&uri, crate::parser::Position { line: 0, column: 11 })
            .unwrap();
        assert!(call.file.uri.path().ends_with("jvmMain/kotlin/TypeAliases.kt"));
        assert_eq!(call.name.text, "Boom");
        // The type written as a type gives the same alias.
        let typed = snapshot
            .definition_at(&uri, crate::parser::Position { line: 1, column: 9 })
            .unwrap();
        assert!(typed.file.uri.path().ends_with("jvmMain/kotlin/TypeAliases.kt"));
        assert_eq!(typed.name.text, "Boom");
    }

    /// An indexer over a JDK-like `src.zip` and a Kotlin standard library
    /// with `expect`/`actual` source sets, and one open file.
    fn over_the_platform(path: &str, text: &str) -> (tempfile::TempDir, Indexer, Url) {
        let directory = tempfile::tempdir().unwrap();
        let jdk = library::tests::jar_named(
            directory.path(),
            "src.zip",
            &[
                (
                    "java.base/java/lang/Object.java",
                    "package java.lang;\npublic class Object {\n    public String toString() { return null; }\n}\n",
                ),
                (
                    "java.base/java/lang/String.java",
                    "package java.lang;\npublic final class String implements CharSequence {\n    public int length() { return 0; }\n    public String trim() { return this; }\n}\n",
                ),
                (
                    "java.base/java/lang/CharSequence.java",
                    "package java.lang;\npublic interface CharSequence {\n    int length();\n    default boolean isEmpty() { return length() == 0; }\n}\n",
                ),
                (
                    "java.base/java/lang/System.java",
                    "package java.lang;\nimport java.io.PrintStream;\npublic final class System {\n    public static final PrintStream out = null;\n}\n",
                ),
                (
                    "java.base/java/io/PrintStream.java",
                    "package java.io;\npublic class PrintStream {\n    public void println(String x) {\n    }\n}\n",
                ),
                (
                    "java.base/java/util/List.java",
                    "package java.util;\npublic interface List<E> {\n    E get(int index);\n    boolean add(E e);\n}\n",
                ),
                (
                    "java.desktop/java/awt/List.java",
                    "package java.awt;\npublic class List {\n    public void addItem(String item) {\n    }\n}\n",
                ),
            ],
        );
        let stdlib = library::tests::jar_named(
            directory.path(),
            "kotlin-stdlib-2.2.20-sources.jar",
            &[
                (
                    "commonMain/kotlin/String.kt",
                    "package kotlin\npublic expect class String : CharSequence {\n    public override val length: Int\n}\n",
                ),
                (
                    "jvmMain/kotlin/String.kt",
                    "package kotlin\npublic actual class String : CharSequence {\n    public actual override val length: Int\n}\n",
                ),
                (
                    "commonMain/kotlin/CharSequence.kt",
                    "package kotlin\npublic interface CharSequence {\n    public val length: Int\n}\n",
                ),
                (
                    "commonMain/kotlin/Collections.kt",
                    "package kotlin.collections\npublic interface Iterable<out T>\npublic interface Collection<out E> : Iterable<E>\npublic interface List<out E> : Collection<E> {\n    public operator fun get(index: Int): E\n}\n",
                ),
                (
                    "commonMain/kotlin/collections/Collections.kt",
                    "package kotlin.collections\npublic fun <T> listOf(vararg elements: T): List<T> = TODO()\n",
                ),
                (
                    "commonMain/generated/_Collections.kt",
                    "package kotlin.collections\npublic fun <T> Iterable<T>.first(): T = TODO()\npublic fun <T> List<T>.first(): T = this[0]\n",
                ),
                (
                    "commonMain/kotlin/text/Strings.kt",
                    "package kotlin.text\npublic expect fun String.uppercase(): String\n",
                ),
                (
                    "jvmMain/kotlin/text/StringsJVM.kt",
                    "package kotlin.text\npublic actual fun String.uppercase(): String = this\n",
                ),
                (
                    "commonMain/kotlin/io/ioH.kt",
                    "package kotlin.io\npublic expect fun println(message: Any?)\n",
                ),
                (
                    "jvmMain/kotlin/io/Console.kt",
                    "package kotlin.io\npublic actual fun println(message: Any?) {\n}\npublic fun println(message: Int) {\n}\n",
                ),
            ],
        );
        let mut indexer = Indexer::new();
        indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("sources")));
        indexer.libraries.replace(&[jdk, stdlib]);
        let uri = Url::parse(&format!("file:///work/{path}")).unwrap();
        indexer.open(
            uri.clone(),
            text.to_owned(),
            Language::of_path(path).unwrap(),
        );
        (directory, indexer, uri)
    }

    /// Where the declaration of what stands at `needle` (its `nth`
    /// character) is: the library file's path below its jar, and the line.
    fn declared_at(
        indexer: &Indexer,
        uri: &Url,
        needle: &str,
        nth: usize,
    ) -> Option<(String, u32)> {
        let text = indexer.text(uri).unwrap();
        let at = text.find(needle).unwrap() + nth;
        let line = text[..at].matches('\n').count() as u32;
        let column = (at - text[..at].rfind('\n').map_or(0, |newline| newline + 1)) as u32;
        let snapshot = indexer.snapshot();
        let found = snapshot.declaration_at(uri, crate::parser::Position { line, column })?;
        let path = found.file.uri.path().to_owned();
        let below_jar = path
            .split_once("-sources-")
            .or_else(|| path.split_once("src-"))?
            .1;
        let below_jar = below_jar
            .split_once('/')
            .map_or(below_jar, |(_, entry)| entry);
        Some((below_jar.to_owned(), found.name.start.line))
    }

    #[test]
    fn the_jdk_is_read_through_what_its_types_return() {
        let (_directory, indexer, uri) = over_the_platform(
            "src/main/java/demo/Main.java",
            "package demo;\n\nclass Main {\n    void run() {\n        System.out.println(\"x\".trim());\n        int n = \"x\".length();\n        boolean empty = \"x\".isEmpty();\n    }\n}\n",
        );
        // `PrintStream` is named by no workspace file: it is read when
        // `System.out` needs it.
        assert_eq!(
            declared_at(&indexer, &uri, "println", 0),
            Some(("java.base/java/io/PrintStream.java".to_owned(), 2))
        );
        assert_eq!(
            declared_at(&indexer, &uri, "trim", 0),
            Some(("java.base/java/lang/String.java".to_owned(), 3))
        );
        assert_eq!(
            declared_at(&indexer, &uri, "length", 0),
            Some(("java.base/java/lang/String.java".to_owned(), 2))
        );
        assert_eq!(
            declared_at(&indexer, &uri, "isEmpty", 0),
            Some(("java.base/java/lang/CharSequence.java".to_owned(), 3))
        );
    }

    #[test]
    fn an_imported_jdk_type_is_the_one_of_its_package() {
        let (_directory, indexer, uri) = over_the_platform(
            "src/main/java/demo/Main.java",
            "package demo;\n\nimport java.util.List;\n\nclass Main {\n    void run(List<String> names) {\n        names.get(0).trim();\n    }\n}\n",
        );
        assert_eq!(
            declared_at(&indexer, &uri, "List<String>", 0),
            Some(("java.base/java/util/List.java".to_owned(), 1))
        );
        // `E` of `List<String>` is a `String`.
        assert_eq!(
            declared_at(&indexer, &uri, "trim", 0),
            Some(("java.base/java/lang/String.java".to_owned(), 3))
        );
    }

    #[test]
    fn kotlin_reads_its_standard_library_and_its_extensions() {
        let (_directory, indexer, uri) = over_the_platform(
            "src/main/kotlin/demo/App.kt",
            "package demo\n\nfun main() {\n    val items = listOf(\"a\", \"b\")\n    val first = items.first()\n    println(first.uppercase())\n    first.length\n}\n",
        );
        assert_eq!(
            declared_at(&indexer, &uri, "listOf", 0),
            Some(("commonMain/kotlin/collections/Collections.kt".to_owned(), 1))
        );
        // `first` of a `List` before `first` of an `Iterable`.
        assert_eq!(
            declared_at(&indexer, &uri, "first()", 0),
            Some(("commonMain/generated/_Collections.kt".to_owned(), 2))
        );
        // The JVM's `actual` declarations stand for the common `expect`s.
        assert_eq!(
            declared_at(&indexer, &uri, "uppercase", 0),
            Some(("jvmMain/kotlin/text/StringsJVM.kt".to_owned(), 1))
        );
        assert_eq!(
            declared_at(&indexer, &uri, "println", 0),
            Some(("jvmMain/kotlin/io/Console.kt".to_owned(), 1))
        );
        // `first` is a `String` — `kotlin.String`, not `java.lang.String`.
        assert_eq!(
            declared_at(&indexer, &uri, "first.length", 6),
            Some(("jvmMain/kotlin/String.kt".to_owned(), 2))
        );
    }

    #[test]
    fn completion_offers_what_the_platform_declares() {
        let (_directory, indexer, uri) = over_the_platform(
            "src/main/kotlin/demo/App.kt",
            "package demo\n\nfun main() {\n    val items = listOf(\"a\")\n    items.fi\n}\n",
        );
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let offered: Vec<String> = crate::feature::completion::offers(
            &snapshot,
            file,
            crate::parser::Position {
                line: 4,
                column: 12,
            },
            None,
        )
        .into_iter()
        .map(|offer| offer.name)
        .collect();
        assert_eq!(offered, vec!["first"]);
    }

    #[test]
    fn the_version_of_an_open_file_is_kept_until_it_closes() {
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Greeter.java").unwrap();
        let never_opened = Url::parse("file:///work/Other.java").unwrap();
        assert_eq!(indexer.version(&uri), None, "a file not open has no version");

        indexer.open(uri.clone(), "class Greeter {}".to_owned(), Language::Java);
        indexer.set_version(&uri, 1);
        assert_eq!(indexer.version(&uri), Some(1));
        indexer.set_version(&uri, 2);
        assert_eq!(indexer.version(&uri), Some(2));

        indexer.close(&uri);
        assert_eq!(indexer.version(&uri), None, "a closed file has no version");
        assert_eq!(indexer.version(&never_opened), None);
    }
}
