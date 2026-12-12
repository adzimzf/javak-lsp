//! What a name means: the layer between the parser's trees and the
//! requests. It reads `Syn` trees only, so it holds for any parser that
//! names its nodes the way the Java grammar does.

mod checks;
mod modern;
mod patterns;
mod resolve;
pub mod rules;
mod tokens;
mod typecheck;
mod typerules;

pub use tokens::{MODIFIERS as TOKEN_MODIFIERS, TYPES as TOKEN_TYPES, Token as SemanticToken};
pub mod compiler;

use std::collections::HashMap;
use std::sync::Arc;

use tower_lsp::lsp_types::Url;

use crate::feature::{MethodShape, Parameter, features};
use crate::indexer::kotlin::extension_key;
use crate::indexer::library::{Libraries, LibraryFile};
use crate::interop;
use crate::language::Language;
use crate::parser::{Position, Syn};

/// How many library files declaring one name are read to find it.
const LIBRARY_FILES_PER_NAME: usize = 4;

/// The workspace's source files, each parsed — the open ones as the editor
/// has them, the others as they are on disk — and the library files the
/// open ones name.
///
/// A library file nothing named when the snapshot was taken is read when
/// an answer needs it — the `PrintStream` of `System.out`, the `String` a
/// literal is — and kept for the rest of the request.
pub struct Snapshot {
    pub files: Vec<FileView>,
    libraries: Option<Arc<Libraries>>,
    /// Library files read while answering.
    read: elsa::sync::FrozenVec<Box<FileView>>,
    /// The types each file declares, by the address of its tree, listed
    /// once per snapshot: a library file is large, and asked often.
    declared_types: elsa::sync::FrozenMap<usize, Vec<TypePath>>,
    /// The members of each type declaration asked about, by the address of
    /// its node: [`members_of`] walks the whole body, and resolving one
    /// name asks for the members of every class around it.
    members: elsa::sync::FrozenMap<usize, Box<Members>>,
    /// What [`Self::type_named`] answered, by the address of the file asked
    /// from and the name: a name is resolved again for every class above
    /// every use of it. The answer is the address of the declaring file
    /// and the child indices leading to the declaration.
    types_named: elsa::sync::FrozenMap<(usize, String), Box<Option<TypeAt>>>,
    /// Every type above a type declaration, by the address of its node:
    /// finding the subtypes of one type asks it of every type there is.
    ancestors: elsa::sync::FrozenMap<usize, Vec<(Url, Position)>>,
    /// The workspace's types that name a supertype, anonymous classes
    /// among them, as the index of their file and the child indices to
    /// their node: what [`Self::subtypes_of`] looks through, listed once.
    extending: std::sync::OnceLock<Vec<(usize, Vec<u32>)>>,
    /// The library files that write a word, by the word, as searched once
    /// per snapshot ([`Self::library_files_containing`]).
    searched: elsa::sync::FrozenMap<String, Vec<Url>>,
    /// The uses of a type or field in more library files than a search
    /// parses, found from their tokens ([`Self::library_uses_by_name`]).
    named_uses: elsa::sync::FrozenMap<String, Vec<(Url, Position)>>,
    /// Which library file each searched one is, to extract it when an
    /// answer names it.
    searched_files: dashmap::DashMap<Url, LibraryFile>,
    /// The names of the methods a type and every type above it declare,
    /// by the type's place, for a type whose whole hierarchy is known.
    method_names: dashmap::DashMap<(Url, u32, u32, usize), Option<MethodNames>>,
    /// The type the diagnostics' rules know an expression to have, by the
    /// expression's node: every rule over an expression asks of the
    /// expressions in it again.
    certain_types: dashmap::DashMap<usize, Option<Type>>,
    /// The project the question is asked from, as jdtls's links to the
    /// JDK name it.
    project: Option<LinkProject>,
    /// The Java level of the file the diagnostics are asked of, where its
    /// build says it.
    java_level: Option<u32>,
}

/// The project a question is asked from, as jdtls names it in a link to
/// the JDK (`jdt://contents/…?=<name>/…`): jdtls measures a table's
/// columns with those links ([`crate::feature::javadoc::jdtls_jdk_link`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkProject {
    /// What jdtls calls the project (a Maven module's `artifactId`).
    pub name: String,
    /// Built by Maven: m2e marks the JDK's entry `maven.pomderived`.
    pub maven: bool,
    /// The module's directory, where its build file is.
    pub dir: std::path::PathBuf,
    /// The level the module was found to have, where its build names none.
    pub java_level: Option<u32>,
    /// [`Self::compiler_level`], read once: it reads the build file.
    level: Arc<std::sync::OnceLock<Option<u32>>>,
}

impl LinkProject {
    pub fn new(
        name: String,
        maven: bool,
        dir: std::path::PathBuf,
        java_level: Option<u32>,
    ) -> Self {
        Self {
            name,
            maven,
            dir,
            java_level,
            level: Arc::default(),
        }
    }

    /// The Java level the module compiles with (the lowest its build
    /// names), as Eclipse takes it. Read from the build file on the first
    /// ask only.
    pub fn compiler_level(&self) -> Option<u32> {
        *self.level.get_or_init(|| {
            crate::dependency_sync::declared_lowest_java_version(&self.dir)
                .and_then(|level| level.parse().ok())
                .or(self.java_level)
        })
    }
}

/// Where a type is declared: the address of its file, and the child
/// indices from the file's root to the declaration.
type TypeAt = (usize, Vec<u32>);

/// Which members of a declaration are asked for.
#[derive(Clone, Copy)]
enum Wanted<'n> {
    Named(&'n str),
    Every,
}

/// A member of a declaration: its name, and the child indices that lead
/// from the declaration to the member and to its name.
type MemberPath = (String, Vec<u32>, Vec<u32>);

/// The members of a declaration, in order, and where each name is among
/// them.
struct Members {
    all: Vec<MemberPath>,
    by_name: HashMap<String, Vec<usize>>,
}

/// A type a file declares: its name, and the child indices that lead to
/// its declaration from the file's root.
type TypePath = (String, Vec<u32>);

/// One parsed file. Text and tree are shared, so a snapshot of many files
/// is cheap to take.
#[derive(Clone)]
pub struct FileView {
    pub uri: Url,
    pub language: Language,
    pub text: Arc<String>,
    pub tree: Arc<Syn>,
    /// A source of a library: read to resolve names, never searched for
    /// uses or renamed.
    pub library: bool,
}

impl FileView {
    /// The text between two places of the file.
    pub fn text_between(&self, start: Position, end: Position) -> String {
        let offset = |at: Position| -> usize {
            let mut line = 0;
            let mut column = 0;
            for (index, character) in self.text.char_indices() {
                if line == at.line && column >= at.column || line > at.line {
                    return index;
                }
                if character == '\n' {
                    line += 1;
                    column = 0;
                } else {
                    column += character.len_utf16() as u32;
                }
            }
            self.text.len()
        };
        let (start, end) = (offset(start), offset(end));
        self.text
            .get(start..end.max(start))
            .unwrap_or_default()
            .to_owned()
    }
}

/// A type as it is written: a name, its arguments and its dimensions.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Type {
    pub name: String,
    pub arguments: Vec<Type>,
    pub dimensions: usize,
    /// `? extends ` or `? super ` in front of a type argument that is a
    /// bounded wildcard, the type being its bound; a bare `?` is named `?`.
    pub wildcard: Option<&'static str>,
    /// What the name is qualified with where it is written so
    /// (`org.demo` of `org.demo.Shape`, `Outer` of `Outer.Inner`).
    pub qualifier: Option<String>,
}

impl Type {
    fn named(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ..Self::default()
        }
    }

    pub fn written(&self) -> String {
        let arguments = if self.arguments.is_empty() {
            String::new()
        } else {
            let inner: Vec<String> = self.arguments.iter().map(Type::written).collect();
            format!("<{}>", inner.join(", "))
        };
        format!(
            "{}{}{arguments}{}",
            self.wildcard.unwrap_or_default(),
            self.name,
            "[]".repeat(self.dimensions)
        )
    }
}

/// Whether some of `places` in a library file is more than an import:
/// a class file holds no import, so a file whose only use of a name is
/// importing it (for its javadoc, say) does not use it, to jdtls.
fn places_beyond_imports(text: &str, places: impl Iterator<Item = Position>) -> bool {
    let lines: Vec<&str> = text.lines().collect();
    places.into_iter().any(|at| {
        lines
            .get(at.line as usize)
            .is_none_or(|line| !line.trim_start().starts_with("import "))
    })
}

/// Whether a search for uses looks into `file`, as jdtls (Eclipse JDT)
/// searches: not into classes it has no source of — what a decompiler
/// wrote, whole jars or the packages a sources jar lacks — where it cannot
/// place a use (a JDK without `src.zip` has none either), nor into a
/// package's annotations (`package-info.java`).
fn searches_uses_in(file: &LibraryFile) -> bool {
    let jar = file.jar.to_string_lossy();
    let decompiled =
        jar.ends_with("-decompiled-sources.jar") || jar.ends_with("-missing-sources.jar");
    !decompiled && !file.entry.ends_with("package-info.java")
}

/// Whether `text` has a `case` label naming `constant` (`case RUNTIME:`).
pub(crate) fn labels_case(text: &str, constant: &str) -> bool {
    text.match_indices("case").any(|(at, _)| {
        let is_part =
            |character: char| character.is_alphanumeric() || character == '_' || character == '$';
        if text[..at].chars().next_back().is_some_and(is_part) {
            return false;
        }
        let rest = text[at + 4..].trim_start();
        rest.len() < text.len() - at - 4
            && rest.starts_with(constant)
            && !rest[constant.len()..].starts_with(|character: char| {
                character.is_alphanumeric() || character == '_' || character == '$'
            })
    })
}

/// Whether `text` writes `word` as a whole word.
fn writes_word(text: &str, word: &str) -> bool {
    let is_part =
        |character: char| character.is_alphanumeric() || character == '_' || character == '$';
    text.match_indices(word).any(|(at, _)| {
        !text[..at].chars().next_back().is_some_and(is_part)
            && !text[at + word.len()..].chars().next().is_some_and(is_part)
    })
}

/// The most library files one search reads and parses.
const LIBRARY_FILES_LIMIT: usize = 500;

/// The names of the methods of a type and the types above it.
pub(crate) type MethodNames = Arc<std::collections::HashSet<String>>;

/// What the type parameters of a declaration stand for here.
pub type Bindings = HashMap<String, Type>;

/// What an argument is wanted as: see `Snapshot::argument_wanted`.
pub(crate) struct ArgumentWanted {
    pub own: Option<Type>,
    pub others: Vec<Type>,
    pub name: Option<String>,
}

/// A declaration the server found, and where.
#[derive(Clone)]
pub struct Found<'a> {
    pub file: &'a FileView,
    /// The declaration itself.
    pub node: &'a Syn,
    /// The identifier a client is sent to.
    pub name: &'a Syn,
    pub bindings: Bindings,
}

impl Found<'_> {
    pub fn selection(&self) -> Position {
        self.name.start
    }
}

impl Snapshot {
    /// These files, and no library to read more from.
    pub fn new(files: Vec<FileView>) -> Self {
        Self {
            files,
            libraries: None,
            read: elsa::sync::FrozenVec::new(),
            declared_types: elsa::sync::FrozenMap::new(),
            members: elsa::sync::FrozenMap::new(),
            types_named: elsa::sync::FrozenMap::new(),
            ancestors: elsa::sync::FrozenMap::new(),
            extending: std::sync::OnceLock::new(),
            searched: elsa::sync::FrozenMap::new(),
            named_uses: elsa::sync::FrozenMap::new(),
            searched_files: dashmap::DashMap::new(),
            method_names: dashmap::DashMap::new(),
            certain_types: dashmap::DashMap::new(),
            project: None,
            java_level: None,
        }
    }

    /// Every library source file that writes `word`, read into the
    /// snapshot (not extracted): what a search for uses looks through
    /// beyond the workspace, as jdtls searches the libraries too.
    pub fn library_files_containing(&self, word: &str) -> Vec<&FileView> {
        self.library_files_where(word.to_owned(), |libraries| {
            libraries.files_containing(word)
        })
    }

    /// The library files that call (or declare) a method called `name`,
    /// read into the snapshot.
    pub fn library_files_calling(&self, name: &str) -> Vec<&FileView> {
        self.library_files_where(format!("calls {name}"), |libraries| {
            libraries.files_calling(name)
        })
    }

    /// The library files whose types may extend a type called `name`
    /// ([`crate::indexer::words::supertype_names`]), read into the
    /// snapshot.
    pub fn library_files_extending(&self, name: &str) -> Vec<&FileView> {
        self.library_files_where(format!("extends {name}"), |libraries| {
            libraries.files_extending(name)
        })
    }

    fn library_files_where(
        &self,
        key: String,
        search: impl Fn(&Libraries) -> Vec<(LibraryFile, String)>,
    ) -> Vec<&FileView> {
        let uris: &[Url] = match self.searched.get(&key) {
            Some(uris) => uris,
            None => {
                let Some(libraries) = self.libraries.as_ref() else {
                    return Vec::new();
                };
                let mut found = search(libraries);
                // A name the libraries write in thousands of files
                // (`equals`, `getMessage`) would take a minute and gigabytes
                // to search through: past the limit they are left out, and
                // only the workspace answers.
                if found.len() > LIBRARY_FILES_LIMIT {
                    found.clear();
                }
                let unread: Vec<(LibraryFile, String, Url)> = found
                    .into_iter()
                    .filter_map(|(file, text)| {
                        let uri = libraries.uri_of(&file)?;
                        Some((file, text, uri))
                    })
                    .collect();
                // Parsed on every core: a common name is written in
                // hundreds of the JDK's files.
                let threads = std::thread::available_parallelism()
                    .map_or(4, std::num::NonZero::get)
                    .min(unread.len().max(1));
                let chunk = unread.len().div_ceil(threads).max(1);
                let parsed: Vec<(LibraryFile, Url, Option<FileView>)> =
                    std::thread::scope(|scope| {
                        let workers: Vec<_> = unread
                            .chunks(chunk)
                            .map(|chunk| {
                                scope.spawn(move || {
                                    chunk
                                        .iter()
                                        .map(|(file, text, uri)| {
                                            let known =
                                                self.every_file().any(|known| known.uri == *uri);
                                            let view = (!known).then(|| FileView {
                                                uri: uri.clone(),
                                                language: file.language,
                                                text: Arc::new(text.clone()),
                                                tree: Arc::new(
                                                    crate::parser::syntax(file.language).tree(text),
                                                ),
                                                library: true,
                                            });
                                            (file.clone(), uri.clone(), view)
                                        })
                                        .collect::<Vec<_>>()
                                })
                            })
                            .collect();
                        workers
                            .into_iter()
                            .flat_map(|worker| worker.join().unwrap_or_default())
                            .collect()
                    });
                let mut uris = Vec::new();
                for (file, uri, view) in parsed {
                    if let Some(view) = view
                        && !self.every_file().any(|known| known.uri == uri)
                    {
                        self.read.push(Box::new(view));
                    }
                    self.searched_files.insert(uri.clone(), file);
                    uris.push(uri);
                }
                self.searched.insert(key, uris)
            }
        };
        uris.iter().filter_map(|uri| self.file(uri)).collect()
    }

    /// Writes a library file an answer names into the cache, so a client
    /// can open it: a searched file is read, not extracted.
    pub fn extract_if_searched(&self, uri: &Url) {
        let (Some(libraries), Some(file)) = (self.libraries.as_ref(), self.searched_files.get(uri))
        else {
            return;
        };
        if let Some(view) = self.file(uri) {
            libraries.extract(&file, &view.text);
        }
    }

    /// The type declared in `file` called `name`, if any: [`types_of`],
    /// listed once.
    fn declared_type<'a>(&self, file: &'a FileView, name: &str) -> Option<&'a Syn> {
        let key = Arc::as_ptr(&file.tree) as usize;
        let listed = match self.declared_types.get(&key) {
            Some(listed) => listed,
            None => {
                let mut listed = Vec::new();
                type_paths(&file.tree, &mut Vec::new(), &mut listed);
                self.declared_types.insert(key, listed)
            }
        };
        let (_, path) = listed.iter().find(|(declared, _)| declared == name)?;
        let mut node: &'a Syn = &file.tree;
        for index in path {
            node = node.children.get(*index as usize)?;
        }
        Some(node)
    }

    /// The same, reading what else it needs from `libraries`.
    /// The members of `declaration` ([`members_of`]) that `wanted` asks
    /// for, listed once per snapshot.
    fn members_named_by<'a>(
        &self,
        declaration: &'a Syn,
        wanted: Wanted<'_>,
    ) -> Vec<(&'a Syn, &'a Syn)> {
        let key = std::ptr::from_ref(declaration) as usize;
        let listed = match self.members.get(&key) {
            Some(listed) => listed,
            None => {
                let all = member_paths(declaration);
                let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
                for (index, (name, _, _)) in all.iter().enumerate() {
                    by_name.entry(name.clone()).or_default().push(index);
                }
                self.members.insert(key, Box::new(Members { all, by_name }))
            }
        };
        let located = |(_, member, name): &MemberPath| {
            Some((at_path(declaration, member)?, at_path(declaration, name)?))
        };
        match wanted {
            Wanted::Named(name) => listed
                .by_name
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|index| located(&listed.all[*index]))
                .collect(),
            Wanted::Every => listed.all.iter().filter_map(located).collect(),
        }
    }

    pub fn reading(mut self, libraries: Option<Arc<Libraries>>) -> Self {
        self.libraries = libraries;
        self
    }

    /// This snapshot asked from `project` ([`LinkProject`]).
    pub fn in_project(mut self, project: Option<LinkProject>) -> Self {
        self.project = project;
        self
    }

    /// This snapshot asked of a file compiled at Java level `level`.
    pub fn at_java_level(mut self, level: Option<u32>) -> Self {
        self.java_level = level;
        self
    }

    /// The libraries this snapshot reads from.
    /// This snapshot with `file` in place of the file at its URI: what is
    /// read of a file as it is about to be (a name completed, a call
    /// closed).
    pub fn with_file(&self, file: FileView) -> Snapshot {
        let uri = file.uri.clone();
        let files = self
            .files
            .iter()
            .filter(|known| known.uri != uri)
            .cloned()
            .chain(std::iter::once(file))
            .collect();
        Snapshot::new(files)
            .reading(self.libraries())
            .in_project(self.project.clone())
    }

    pub fn libraries(&self) -> Option<Arc<Libraries>> {
        self.libraries.clone()
    }

    pub fn file(&self, uri: &Url) -> Option<&FileView> {
        self.every_file().find(|file| &file.uri == uri)
    }

    /// The files the snapshot was taken with, then the library files read
    /// since.
    fn every_file(&self) -> impl Iterator<Item = &FileView> {
        self.files.iter().chain(self.read.iter())
    }

    /// The library file at `uri` (where [`Libraries::uri_of`] puts it), read
    /// now unless it already is or `uri` is no library file.
    pub fn read_library_at(&self, uri: &Url) -> Option<&FileView> {
        if let Some(known) = self.file(uri) {
            return Some(known);
        }
        let libraries = self.libraries.as_ref()?;
        let stem = std::path::Path::new(uri.path()).file_stem()?.to_str()?;
        let file = libraries
            .declaring(stem)
            .into_iter()
            .find(|file| libraries.uri_of(file).as_ref() == Some(uri))?;
        self.library_file(&file)
    }

    /// A library file, read now unless it already is.
    fn library_file(&self, file: &LibraryFile) -> Option<&FileView> {
        let loaded = self.libraries.as_ref()?.load(file)?;
        if let Some(known) = self.every_file().find(|known| known.uri == loaded.uri) {
            return Some(known);
        }
        Some(self.read.push_get(Box::new(FileView {
            uri: loaded.uri.clone(),
            language: loaded.language,
            text: loaded.text.clone(),
            tree: loaded.tree.clone(),
            library: true,
        })))
    }

    /// Library files declaring `name` in `package` (in any package when
    /// none is asked for), files of `prefer`'s language first, each read.
    fn library_files<'a>(
        &'a self,
        mut candidates: Vec<LibraryFile>,
        package: Option<&str>,
        prefer: Language,
    ) -> impl Iterator<Item = &'a FileView> {
        candidates.retain(|candidate| package.is_none_or(|wanted| candidate.package == wanted));
        candidates.sort_by_key(|candidate| (candidate.language != prefer, candidate.rank));
        candidates
            .into_iter()
            .take(LIBRARY_FILES_PER_NAME)
            .filter_map(move |candidate| self.library_file(&candidate))
    }

    /// The JDK's own declaration of a type the workspace declares in a
    /// `java` package: the one jdtls reads, the workspace's being none its
    /// search finds.
    pub fn jdk_counterpart<'a>(&'a self, found: &Found<'a>) -> Option<Found<'a>> {
        if found.file.library
            || !features(found.file.language).reserves_java_packages_for_jdk()
            || !is_type_declaration(found.node)
        {
            return None;
        }
        let package = self.package(found.file)?;
        if package != "java" && !package.starts_with("java.") {
            return None;
        }
        let name = found.name.text.as_str();
        let candidates = self.libraries.as_ref()?.declaring(name);
        self.library_files(candidates, Some(&package), found.file.language)
            .find_map(|file| {
                let declaration = file.tree.children.iter().find(|node| {
                    is_type_declaration(node)
                        && node.child("name").is_some_and(|named| named.text == name)
                })?;
                self.declared(file, declaration)
            })
    }

    /// The package a file declares.
    pub(crate) fn package(&self, file: &FileView) -> Option<String> {
        let declaration = file.tree.first("package_declaration")?;
        Some(
            declaration
                .children
                .iter()
                .find(|child| matches!(child.kind.as_str(), "scoped_identifier" | "identifier"))?
                .text
                .clone(),
        )
    }

    /// The declaration of the type called `name`, as the file at `from`
    /// sees it: its own types first, then what it imports by name, then
    /// its package, what it imports on demand, what its language imports
    /// on its own (`java.lang`, `kotlin.collections`), then anything else
    /// the workspace or its libraries declare.
    pub fn type_named<'a>(&'a self, name: &str, from: &'a FileView) -> Option<Found<'a>> {
        let key = (std::ptr::from_ref(from) as usize, name.to_owned());
        let answer = match self.types_named.get(&key) {
            Some(answer) => answer,
            None => {
                let found = self.type_named_uncached(name, from).and_then(|found| {
                    let path = indices_to(&found.file.tree, found.node)?;
                    Some((std::ptr::from_ref(found.file) as usize, path))
                });
                self.types_named.insert(key, Box::new(found))
            }
        };
        let (file, path) = answer.as_ref()?;
        let file = self
            .every_file()
            .find(|known| std::ptr::from_ref(*known) as usize == *file)?;
        self.declared(file, at_path(&file.tree, path)?)
    }

    /// Whether `name` is a type the file at `from` can write by that name:
    /// one it declares, imports, finds in its package or in `java.lang`.
    /// [`Self::type_named`] also answers with a type of any package, which a
    /// file that imports nothing for it does not see.
    pub fn type_is_in_scope(&self, name: &str, from: &FileView) -> bool {
        let Some(found) = self.type_named(name, from) else {
            return false;
        };
        if name.contains('.') || std::ptr::eq(found.file, from) {
            return true;
        }
        let qualified = self.qualified_type_name(found.file, found.node);
        let package = self.package(found.file).unwrap_or_default();
        if qualified
            .strip_prefix(&format!("{package}."))
            .is_some_and(|rest| rest.contains('.'))
        {
            return true;
        }
        let own = self.package(from).unwrap_or_default();
        package == own
            || features(from.language)
                .implicit_packages()
                .contains(&package.as_str())
            || imports(from).into_iter().any(|import| {
                if import.wildcard {
                    import.name == package
                } else {
                    import.visible_name() == name && import.name == qualified
                }
            })
    }

    fn type_named_uncached<'a>(&'a self, name: &str, from: &'a FileView) -> Option<Found<'a>> {
        if let Some((qualifier, last)) = name.rsplit_once('.') {
            return self.type_qualified(qualifier, last, from);
        }
        if let Some(declaration) = self.declared_type(from, name) {
            // In Kotlin a single-type import hides a top-level type of the
            // file or its package of the same name: `import filepeek.FilePeek`
            // names the library class in the file that declares an
            // `object FilePeek`.
            let hidden = features(from.language).import_hides_declared_type()
                && from
                    .tree
                    .children
                    .iter()
                    .any(|top| std::ptr::eq(top, declaration))
                && imports(from).into_iter().any(|import| {
                    !import.wildcard
                        && import.visible_name() == name
                        && import.qualifier() != self.package(from).unwrap_or_default()
                        && self
                            .type_in_package(
                                import.last_segment(),
                                Some(import.qualifier()),
                                from.language,
                            )
                            .is_some()
                });
            if !hidden {
                return self.declared(from, declaration);
            }
        }
        // A member type the file's classes inherit (`Method` in a class
        // that implements `Connection`) hides an import of the name.
        if features(from.language).inherits_member_types()
            && let Some(found) = self.inherited_member_type(name, from)
        {
            return Some(found);
        }
        let imported = imports(from)
            .into_iter()
            .find(|import| !import.wildcard && import.visible_name() == name);
        let prefer = from.language;
        if let Some(import) = imported {
            // A single-type import decides what the name is: where it names
            // nothing, the name is nothing, not a type of the same name in
            // some other package. An aliased one names its own type.
            let name = import.last_segment();
            return self
                .type_in_package(name, Some(import.qualifier()), prefer)
                .or_else(|| self.type_qualified_without_fallback(import.qualifier(), name, from));
        }
        let package = self.package(from);
        let own = package.as_deref().unwrap_or("");
        // The package's top-level types, then on-demand imports and
        // `java.lang`; a nested type of the package only after them all.
        if let Some(found) = self.type_in_package_where(name, Some(own), prefer, false) {
            return Some(found);
        }
        let on_demand = imports(from).into_iter().filter(|import| import.wildcard);
        for import in on_demand {
            if let Some(found) = self.type_in_package(name, Some(&import.name), prefer) {
                return Some(found);
            }
        }
        for implicit in features(prefer).implicit_packages() {
            if let Some(found) = self.type_in_package(name, Some(implicit), prefer) {
                return Some(found);
            }
        }
        if let Some(found) = self.type_in_package(name, Some(own), prefer) {
            return Some(found);
        }
        self.type_in_package(name, None, prefer)
    }

    /// A member type called `name` of a supertype of a class `from`
    /// declares. Looking it up resolves supertypes, which looks names up
    /// again: a lookup inside one is not repeated.
    fn inherited_member_type<'a>(&'a self, name: &str, from: &'a FileView) -> Option<Found<'a>> {
        thread_local! {
            static LOOKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if LOOKING.with(|looking| looking.replace(true)) {
            return None;
        }
        let found = (|| {
            let classes: Vec<&Syn> = from
                .tree
                .walk()
                .into_iter()
                .filter(|node| is_type_declaration(node))
                .collect();
            let mut seen = Vec::new();
            let mut queue: Vec<Found<'a>> = Vec::new();
            for class in classes {
                if let Some(declared) = self.declared(from, class) {
                    queue.extend(self.supertypes(&declared));
                }
            }
            while let Some(supertype) = queue.pop() {
                let key = (supertype.file.uri.clone(), supertype.node.start);
                if seen.contains(&key) || seen.len() > 32 {
                    continue;
                }
                seen.push(key);
                let member = supertype
                    .node
                    .children
                    .iter()
                    .find(|child| child.field.as_deref() == Some("body"))
                    .and_then(|body| {
                        body.children.iter().find(|child| {
                            is_type_declaration(child)
                                && child.child("name").is_some_and(|named| named.text == name)
                        })
                    });
                if let Some(member) = member {
                    return self.declared(supertype.file, member);
                }
                queue.extend(self.supertypes(&supertype));
            }
            None
        })();
        LOOKING.with(|looking| looking.set(false));
        found
    }

    /// `com.demo.shapes.Circle` is the `Circle` of that package;
    /// `Outer.Inner` is the `Inner` declared inside `Outer`.
    fn type_qualified<'a>(
        &'a self,
        qualifier: &str,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if let Some(found) = self.type_in_package(name, Some(qualifier), from.language) {
            return Some(found);
        }
        let outer = self.type_named(qualifier, from)?;
        let nested = nested_types(outer.node)
            .into_iter()
            .find(|node| node.child("name").is_some_and(|named| named.text == name))?;
        self.declared(outer.file, nested)
    }

    /// `Outer.Inner` of an import, where `Outer` is itself named in full.
    fn type_qualified_without_fallback<'a>(
        &'a self,
        qualifier: &str,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        let (package, outer) = qualifier.rsplit_once('.').unwrap_or(("", qualifier));
        // `org.demo.Document.OutputSettings`: the outer type may itself be
        // a member type, reached through the types before it.
        let outer = self
            .type_in_package(outer, Some(package), from.language)
            .or_else(|| {
                (!package.is_empty())
                    .then(|| self.type_qualified_without_fallback(package, outer, from))
                    .flatten()
            })?;
        let nested = nested_types(outer.node)
            .into_iter()
            .find(|node| node.child("name").is_some_and(|named| named.text == name))?;
        self.declared(outer.file, nested)
    }

    /// The type called `name` declared in `package` (`""` for the unnamed
    /// one), or in any package when none is asked for: in the snapshot's
    /// files, else in a library file of `prefer`'s language, else of the
    /// other.
    fn type_in_package<'a>(
        &'a self,
        name: &str,
        package: Option<&str>,
        prefer: Language,
    ) -> Option<Found<'a>> {
        self.type_in_package_where(name, package, prefer, true)
    }

    /// [`Self::type_in_package`], with the package's nested types only
    /// where `nested` says so.
    fn type_in_package_where<'a>(
        &'a self,
        name: &str,
        package: Option<&str>,
        prefer: Language,
        nested: bool,
    ) -> Option<Found<'a>> {
        let declaring = |file: &'a FileView| {
            let declaration = self.declared_type(file, name)?;
            self.declared(file, declaration)
        };
        let in_package = |file: &&FileView| {
            package.is_none_or(|wanted| self.package(file).as_deref().unwrap_or("") == wanted)
        };
        // A package's members are its top-level types: `Tag` of the package
        // is `Tag`, not `Token.Tag`, whichever file is read first.
        let top_level = |file: &'a FileView| {
            file.tree
                .children
                .iter()
                .find(|node| {
                    is_type_declaration(node)
                        && node.child("name").is_some_and(|named| named.text == name)
                })
                .and_then(|declaration| self.declared(file, declaration))
        };
        if let Some(found) = self.every_file().filter(in_package).find_map(top_level) {
            return Some(found);
        }
        if !nested {
            return None;
        }
        // A library's top-level type before any nested one of the same
        // name: `java.util.ArrayList`, not `Arrays.ArrayList` because
        // `Arrays.java` happens to be read already.
        let candidates = self
            .libraries
            .as_ref()
            .map(|libraries| libraries.declaring(name))
            .unwrap_or_default();
        let library: Vec<&'a FileView> = self
            .library_files(candidates, package, prefer)
            .filter(in_package)
            .collect();
        if let Some(found) = library.iter().copied().find_map(top_level) {
            return Some(found);
        }
        if let Some(found) = self.every_file().filter(in_package).find_map(declaring) {
            return Some(found);
        }
        library.into_iter().find_map(declaring)
    }

    fn declared<'a>(&self, file: &'a FileView, node: &'a Syn) -> Option<Found<'a>> {
        Some(Found {
            file,
            node,
            name: node.child("name")?,
            bindings: Bindings::new(),
        })
    }

    /// The supertypes of a declaration, resolved.
    pub(crate) fn supertypes<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let mut found = Vec::new();
        if of.node.kind == "object_creation_expression" {
            let created = of.node.child("type").map(type_of_node);
            if let Some(written) = created {
                found.extend(self.of_type(&written, of.file));
            }
            return found;
        }
        for list in of.node.children.iter().filter(|child| {
            matches!(
                child.kind.as_str(),
                "superclass" | "super_interfaces" | "extends_interfaces" | "interface_type_list"
            ) || (of.node.kind == "type_parameter" && child.kind == "type_bound")
        }) {
            // A type variable has the members of every bound:
            // `E extends Enum<E> & EnumIf<V>` reads `getVal()` of `EnumIf`.
            // Each type listed, whole: `Outer.Base<T>` is one supertype, not
            // `Outer`, `Base` and `T`.
            for named in outermost_types(list) {
                let written = substituted(type_of_node(named), &of.bindings);
                if let Some(supertype) = self.of_type(&written, of.file) {
                    found.push(supertype);
                }
            }
        }
        found
    }

    /// A member called `name` of a declaration or of anything above it,
    /// with the arguments a call passes it, and the file the call is written
    /// in, where there is a choice.
    pub fn member<'a>(
        &'a self,
        of: &Found<'a>,
        name: &str,
        call: Option<(&Syn, &FileView)>,
    ) -> Option<Found<'a>> {
        let mut candidates = Vec::new();
        self.members_named(of, name, &mut candidates, &mut 0);
        // Java calls a Kotlin property's accessors: `getRadius()` of
        // `val radius`, `isEmpty()` of `val isEmpty`, `setLabel(…)`.
        if candidates.is_empty()
            && call.is_some_and(|(_, from)| {
                interop::calls_property_accessors(from.language, of.file.language)
            })
        {
            for property in kotlin_properties_of_accessor(name) {
                let mut found = Vec::new();
                self.members_named(of, &property, &mut found, &mut 0);
                found.retain(|candidate| is_kotlin_property(candidate.node));
                if !found.is_empty() {
                    return found.into_iter().next();
                }
            }
        }
        // Kotlin reads what a class's companion object holds as the class's
        // own: `Circle.PI`, or `PI` inside `Circle`.
        if candidates.is_empty() && features(of.file.language).has_companion_objects() {
            for companion in of
                .node
                .child("body")
                .into_iter()
                .flat_map(|body| &body.children)
            {
                if companion.kind == "companion_object" {
                    let holder = Found {
                        node: companion,
                        ..of.clone()
                    };
                    self.members_named(&holder, name, &mut candidates, &mut 0);
                }
            }
        }
        // A call means a method, not a field of the same name.
        if call.is_some()
            && candidates
                .iter()
                .any(|candidate| is_callable(candidate.node))
        {
            candidates.retain(|candidate| is_callable(candidate.node));
        }
        if candidates.len() > 1
            && let Some((arguments, from)) = call
        {
            // The arguments are typed where the call is written, not where
            // the member is declared.
            if let Some(chosen) = self.overload(&candidates, Some(arguments), from) {
                return Some(chosen);
            }
        }
        candidates.into_iter().next()
    }

    /// Every member of this type and its supertypes called `name`,
    /// nearest first.
    fn members_named<'a>(
        &'a self,
        of: &Found<'a>,
        name: &str,
        found: &mut Vec<Found<'a>>,
        depth: &mut usize,
    ) {
        self.members_where(of, Wanted::Named(name), found, depth);
    }

    /// Every member of this type and its supertypes that `wanted` asks
    /// for, nearest first.
    fn members_where<'a>(
        &'a self,
        of: &Found<'a>,
        wanted: Wanted<'_>,
        found: &mut Vec<Found<'a>>,
        depth: &mut usize,
    ) {
        if *depth > 8 {
            return;
        }
        *depth += 1;
        for (member, identifier) in self.members_named_by(of.node, wanted) {
            found.push(Found {
                file: of.file,
                node: member,
                name: identifier,
                bindings: of.bindings.clone(),
            });
        }
        for supertype in self.supertypes(of) {
            self.members_where(&supertype, wanted, found, depth);
        }
    }

    /// The overload a call picks: the one with as many parameters as the
    /// call has arguments, and whose parameter types the arguments are —
    /// else the one whose parameter types the arguments' types extend
    /// (`println(Any?)` for a `String`).
    fn overload<'a>(
        &'a self,
        candidates: &[Found<'a>],
        arguments: Option<&Syn>,
        from: &FileView,
    ) -> Option<Found<'a>> {
        let arguments = arguments?;
        let passed: Vec<&Syn> = arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .collect();
        let mut same_count: Vec<&Found<'a>> = candidates
            .iter()
            .filter(|candidate| parameters_of(candidate.node).len() == passed.len())
            .collect();
        // Where Kotlin has no overload of that many parameters, one whose
        // other parameters have default values takes the call: `fail()` is
        // `fail(description: String? = null, cause: Throwable? = null)`.
        if same_count.is_empty() && features(from.language).has_default_arguments() {
            same_count = candidates
                .iter()
                .filter(|candidate| {
                    let defaulted = defaulted_parameters(candidate.node);
                    defaulted.len() > passed.len()
                        && defaulted[passed.len()..].iter().all(|defaulted| *defaulted)
                })
                .collect();
            same_count.sort_by_key(|candidate| parameters_of(candidate.node).len());
        }
        // Each argument is typed once, however many overloads there are.
        let given: Vec<std::cell::OnceCell<Option<Type>>> =
            passed.iter().map(|_| std::cell::OnceCell::new()).collect();
        let given_at = |index: usize| {
            given[index]
                .get_or_init(|| self.type_of_expression(passed[index], from))
                .as_ref()
        };
        let accepted: Vec<std::cell::OnceCell<Vec<String>>> =
            passed.iter().map(|_| std::cell::OnceCell::new()).collect();
        let accepted_at = |index: usize| {
            accepted[index].get_or_init(|| {
                let mut names = vec!["Any".to_owned(), "Object".to_owned()];
                let family = given_at(index)
                    .and_then(|given| self.of_type(given, from))
                    .map(|declaration| self.with_supertypes(&declaration))
                    .unwrap_or_default();
                names.extend(family.iter().map(|member| member.name.text.clone()));
                names
            })
        };
        let wanted = |candidate: &Found<'_>| -> Vec<Option<Type>> {
            parameters_of(candidate.node)
                .iter()
                .take(passed.len())
                .map(|parameter| parameter.child("type").map(type_of_node))
                .collect()
        };
        let exact = same_count.iter().find(|candidate| {
            wanted(candidate).iter().enumerate().all(|(index, wanted)| {
                match (wanted, given_at(index)) {
                    (Some(wanted), Some(given)) => {
                        wanted.name == given.name && wanted.dimensions == given.dimensions
                    }
                    _ => false,
                }
            })
        });
        let wider =
            || {
                same_count.iter().find(|candidate| {
                    wanted(candidate).iter().enumerate().all(|(index, wanted)| {
                        let Some(wanted) = wanted else {
                            return false;
                        };
                        // A lambda or a method reference is a functional
                        // interface: any interface fits it, a class does not.
                        if matches!(
                            passed[index].kind.as_str(),
                            "lambda_expression" | "method_reference"
                        ) {
                            return self.of_type(wanted, candidate.file).is_some_and(
                                |declaration| declaration.node.kind == "interface_declaration",
                            );
                        }
                        let exactly = given_at(index).is_some_and(|given| {
                            given.name == wanted.name && given.dimensions == wanted.dimensions
                        });
                        // An array is wanted as an array of the same depth whose
                        // element type the given one's is or extends.
                        let array = wanted.dimensions > 0
                            && given_at(index).is_some_and(|given| {
                                given.dimensions == wanted.dimensions && !is_primitive(&given.name)
                            })
                            && accepted_at(index).contains(&wanted.name);
                        exactly
                            || array
                            || wanted.dimensions == 0 && accepted_at(index).contains(&wanted.name)
                    })
                })
            };
        // `format(String, Object...)` takes any number of arguments after
        // its fixed ones.
        let every: Vec<&Found<'a>> = candidates.iter().collect();
        let spread = || {
            let fitting: Vec<&&Found<'a>> = every
                .iter()
                .filter(|candidate| {
                    let parameters = parameters_of(candidate.node);
                    let Some(last) = parameters
                        .last()
                        .filter(|last| last.kind == "spread_parameter")
                    else {
                        return false;
                    };
                    let fixed = parameters.len() - 1;
                    let fixed_fit = passed.len() >= fixed
                        && wanted(candidate).iter().take(fixed).enumerate().all(
                            |(index, wanted)| {
                                let Some(wanted) = wanted else {
                                    return false;
                                };
                                given_at(index).is_none_or(|given| given.name == wanted.name)
                                    || accepted_at(index).contains(&wanted.name)
                            },
                        );
                    // What is passed for the varargs is of their element type,
                    // or is their array itself.
                    let element = last.children.first().map(type_of_node);
                    let rest_fit = (fixed..passed.len()).all(|index| {
                        let (Some(element), Some(given)) = (element.as_ref(), given_at(index))
                        else {
                            return true;
                        };
                        if given.dimensions == element.dimensions + 1 {
                            return given.name == element.name
                                || accepted_at(index).contains(&element.name);
                        }
                        let primitive_given = is_primitive(&given.name) && given.dimensions == 0;
                        if primitive_given {
                            // A primitive goes to a primitive or, boxed, to `Object`.
                            // A type variable (`T... values`) takes it boxed too.
                            return is_primitive(&element.name)
                                || element.name.len() == 1
                                || matches!(
                                    element.name.as_str(),
                                    "Object" | "Number" | "Comparable" | "Serializable"
                                );
                        }
                        given.dimensions == element.dimensions
                            && (given.name == element.name
                                || accepted_at(index).contains(&element.name)
                                || element.name.len() == 1)
                    });
                    fixed_fit && rest_fit
                })
                .collect();
            // The most specific: the one fixing the most parameters.
            let most = fitting
                .iter()
                .map(|candidate| parameters_of(candidate.node).len())
                .max()?;
            fitting
                .into_iter()
                .find(|candidate| parameters_of(candidate.node).len() == most)
        };
        // A Kotlin argument whose type the sources do not give (`listOf(…)`)
        // refutes no overload: the one with as many parameters as arguments
        // goes before one that spreads its last parameter, as the Kotlin
        // compiler prefers a call that needs no vararg expansion.
        let unrefuted = || {
            if !features(from.language).prefers_overload_without_vararg_expansion() {
                return None;
            }
            same_count.iter().find(|candidate| {
                wanted(candidate).iter().enumerate().all(|(index, wanted)| {
                    match (wanted, given_at(index)) {
                        (Some(wanted), Some(given)) => {
                            wanted.name == given.name || accepted_at(index).contains(&wanted.name)
                        }
                        (_, None) => true,
                        (None, Some(_)) => false,
                    }
                })
            })
        };
        let fits = exact.or_else(wider).or_else(unrefuted).or_else(spread);
        // Short of a fit, an overload taking as many arguments as are
        // passed, before one that cannot take them.
        let chosen = fits.or_else(|| same_count.first())?;
        Some(Found {
            file: chosen.file,
            node: chosen.node,
            name: chosen.name,
            bindings: chosen.bindings.clone(),
        })
    }

    /// The type an expression has, as far as the sources say.
    pub fn type_of_expression(&self, expression: &Syn, from: &FileView) -> Option<Type> {
        let at = expression.start;
        match expression.kind.as_str() {
            "identifier" => {
                if features(from.language).has_smart_casts()
                    && let Some(narrowed) = smart_cast(expression, from)
                {
                    return Some(narrowed);
                }
                let Some(declaration) = self.name_in_scope(&expression.text, from, at) else {
                    if features(from.language).has_implicit_lambda_parameter()
                        && expression.text == "it"
                    {
                        return self.implicit_lambda_parameter(expression, from);
                    }
                    return None;
                };
                self.type_of_declaration(&declaration)
            }
            "this" => Some(Type::named(&enclosing_type(&from.tree, at)?.0)),
            "named_argument" => self.type_of_expression(expression.child("value")?, from),
            // `String.class` is a `Class<String>`.
            "class_literal" => {
                let named = expression.children.first().map(type_of_node)?;
                Some(Type {
                    arguments: vec![named],
                    ..Type::named("Class")
                })
            }
            "field_access" => {
                let object = expression.child("object")?;
                let field = expression.child("field")?;
                if field.kind == "this" {
                    return Some(type_of_node(object));
                }
                // `Circle::class` is a `KClass<Circle>`.
                if features(from.language).has_class_reference_operator()
                    && field.text == "class"
                    && expression
                        .children
                        .iter()
                        .any(|child| child.kind == "." && child.text == "::")
                {
                    return Some(Type {
                        arguments: vec![Type::named(&object.text)],
                        qualifier: Some("kotlin.reflect".to_owned()),
                        ..Type::named("KClass")
                    });
                }
                let owner = match self.type_of_expression(object, from) {
                    Some(receiver) => self.members_holder(&receiver, from, object.start)?,
                    // `Token.TokenType.StartTag`: the object names a type.
                    None => {
                        let written: String = object.text.split_whitespace().collect();
                        let names_a_type = written.split('.').all(|part| {
                            !part.is_empty()
                                && part.chars().all(|character| {
                                    character.is_alphanumeric() || character == '_'
                                })
                        });
                        let first = written.split('.').next().unwrap_or_default();
                        if !names_a_type
                            || self
                                .name_in_scope(first, from, object.start)
                                .is_some_and(|found| !is_type_declaration(found.node))
                        {
                            return None;
                        }
                        self.type_named(&written, from)
                            .filter(|found| is_type_declaration(found.node))?
                    }
                };
                // A member type is found in the owner's body.
                let member_type = owner.node.child("body").and_then(|body| {
                    body.children.iter().find(|child| {
                        is_type_declaration(child)
                            && child
                                .child("name")
                                .is_some_and(|named| named.text == field.text)
                    })
                });
                let member = match member_type {
                    Some(declaration) => self.declared(owner.file, declaration)?,
                    None => self
                        .member(&owner, &field.text, None)
                        .filter(|member| !is_private_java_field(member, from))
                        .or_else(|| self.java_getter(&owner, &field.text, from))
                        .or_else(|| {
                            let receiver = self.type_of_expression(object, from)?;
                            self.extension_property(&receiver, &field.text, from)
                        })?,
                };
                // `Token.TokenType`: a member type, named in full so that it
                // is not taken for another type of its simple name.
                if is_type_declaration(member.node) {
                    let qualified = self.qualified_type_name(member.file, member.node);
                    let (qualifier, name) = qualified.rsplit_once('.')?;
                    return Some(Type {
                        qualifier: Some(qualifier.to_owned()),
                        ..Type::named(name)
                    });
                }
                self.type_of_declaration(&member)
            }
            "method_invocation" => {
                let method = self.invoked(expression, from)?;
                if is_type_declaration(method.node) || is_constructor(method.node) {
                    return Some(Type::named(&method.name.text));
                }
                let returned = self.type_of_declaration(&method)?;
                // A type variable the arguments bind is what they bind it to,
                // even to a variable of the caller's of the same name.
                match self.inferred_from_arguments(&method, &returned, expression, from) {
                    Some(inferred) => Some(inferred),
                    None => Some(self.unbound_variable_erased(&method, returned)),
                }
            }
            "object_creation_expression" => expression.child("type").map(type_of_node),
            // `new Node[0]` is a `Node[]`.
            "array_creation_expression" => {
                let element = expression.child("type").map(type_of_node)?;
                let dimensions = expression
                    .walk()
                    .into_iter()
                    .filter(|node| node.kind == "dimensions_expr")
                    .count()
                    + expression
                        .children
                        .iter()
                        .filter(|child| child.kind == "dimensions")
                        .map(|dimensions| dimensions.text.matches('[').count())
                        .sum::<usize>();
                Some(Type {
                    dimensions: element.dimensions + dimensions,
                    ..element
                })
            }
            "cast_expression" => expression.child("type").map(type_of_node),
            "parenthesized_expression" => {
                let inner = first_expression(expression)?;
                self.type_of_expression(inner, from)
            }
            "ternary_expression" => {
                let consequence = expression.child("consequence")?;
                self.type_of_expression(consequence, from)
            }
            "array_access" => {
                let array = expression.child("array")?;
                let mut element = self.type_of_expression(array, from)?;
                element.dimensions = element.dimensions.saturating_sub(1);
                Some(element)
            }
            // `names[0]` of a Kotlin value is what its `get` operator returns.
            "index_expression" => {
                let indexed = expression.children.first()?;
                let receiver = self.type_of_expression(indexed, from)?;
                let owner = self.members_holder(&receiver, from, indexed.start)?;
                let getter = self
                    .member(&owner, "get", None)
                    .filter(|getter| is_callable(getter.node))?;
                self.type_of_declaration(&getter)
            }
            "string_literal" => Some(Type::named("String")),
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "binary_integer_literal"
            | "octal_integer_literal"
            | "decimal_floating_point_literal"
            | "character_literal"
            | "true"
            | "false" => Some(Type::named(
                features(from.language).literal_type(&expression.kind, &expression.text),
            )),
            "binary_expression" => {
                // A comparison or a logical operator yields a boolean,
                // whatever its operands are (JLS 15.20, 15.21, 15.23, 15.24).
                if expression.child("operator").is_some_and(|operator| {
                    matches!(
                        operator.text.as_str(),
                        "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||"
                    )
                }) {
                    return Some(Type::named("boolean"));
                }
                let left = expression.child("left")?;
                self.type_of_expression(left, from)
            }
            "super" => {
                let (name, _) = enclosing_type(&from.tree, at)?;
                let declaration = self.type_named(&name, from)?;
                let supertype = self.supertypes(&declaration).into_iter().next()?;
                let mut written = Type::named(&supertype.name.text);
                // `extends AbstractBag<String>`: the arguments it binds.
                let arguments: Option<Vec<Type>> = type_parameter_names(supertype.node)
                    .iter()
                    .map(|name| supertype.bindings.get(name).cloned())
                    .collect();
                written.arguments = arguments.unwrap_or_default();
                Some(written)
            }
            _ => None,
        }
    }

    /// What a generic method returns once its type parameters are bound
    /// by the arguments of the call: `<T> T unwrap(T value)` called with a
    /// `Dog` returns a `Dog`, `listOf("a")` a `List<String>`.
    fn inferred_from_arguments(
        &self,
        method: &Found<'_>,
        returned: &Type,
        call: &Syn,
        from: &FileView,
    ) -> Option<Type> {
        if !mentions(returned, &type_parameter_names(method.node)) {
            return None;
        }
        let bindings = self.bound_by_arguments(method, call, from)?;
        if bindings.is_empty() {
            return None;
        }
        Some(substituted(returned.clone(), &bindings))
    }

    /// The type parameters of a generic method that the arguments of a
    /// call to it bind: `<T> T unwrap(T value)` called with a `Dog` binds
    /// `T` to `Dog`.
    fn bound_by_arguments(
        &self,
        method: &Found<'_>,
        call: &Syn,
        from: &FileView,
    ) -> Option<Bindings> {
        let introduced = type_parameter_names(method.node);
        let passed: Vec<&Syn> = call
            .child("arguments")?
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .collect();
        let mut bindings = Bindings::new();
        let parameters = parameters_of(method.node);
        for (index, argument) in passed.iter().enumerate() {
            // The arguments past the last parameter go to its varargs.
            let Some(parameter) = parameters.get(index.min(parameters.len().saturating_sub(1)))
            else {
                continue;
            };
            let spread = parameter.kind == "spread_parameter";
            if index >= parameters.len() && !spread {
                continue;
            }
            let written = if spread {
                parameter
                    .children
                    .iter()
                    .find(|child| {
                        child.field.as_deref() == Some("type")
                            || child.kind.ends_with("_type")
                            || child.kind == "type_identifier"
                    })
                    .map(type_of_node)
            } else {
                parameter.child("type").map(type_of_node)
            };
            let Some(mut written) = written else {
                continue;
            };
            if !mentions(&written, &introduced) {
                continue;
            }
            // A lambda gives the type its body returns to what its
            // interface's method returns: `map(m -> m.toString())` binds
            // the `R` of `Function<? super T, ? extends R>` to `String`.
            if argument.kind == "lambda_expression" {
                if let Some(returned) = self.lambda_returns(&written, argument, method.file, from) {
                    let wanted = self.functional_return(&written, method.file);
                    if let Some(wanted) = wanted {
                        unify(&wanted, &returned, &introduced, &mut bindings);
                    }
                }
                continue;
            }
            let Some(given) = self.type_of_expression(argument, from) else {
                continue;
            };
            // One varargs argument may be the array itself.
            if spread && given.dimensions > written.dimensions {
                written.dimensions += 1;
            }
            unify(&written, &given, &introduced, &mut bindings);
        }
        Some(bindings)
    }

    /// What the single abstract method of the functional interface
    /// `written` returns, in the type arguments `written` gives it, a
    /// wildcard's bound for a wildcard.
    fn functional_return(&self, written: &Type, from: &FileView) -> Option<Type> {
        let interface = self.of_type(written, from)?;
        let method = self
            .with_supertypes(&interface)
            .into_iter()
            .find_map(|owner| {
                members_of(owner.node)
                    .into_iter()
                    .find(|(member, _)| {
                        member.kind == "method_declaration"
                            && member.child("body").is_none()
                            && !member.first("modifiers").is_some_and(|modifiers| {
                                modifiers
                                    .text
                                    .split_whitespace()
                                    .any(|word| matches!(word, "static" | "default"))
                            })
                    })
                    .map(|(member, _)| (member, owner.bindings.clone()))
            })?;
        let returned = method.0.child("type").map(type_of_node)?;
        let returned = substituted(returned, &method.1);
        Some(Type {
            wildcard: None,
            ..returned
        })
    }

    /// The type an expression lambda's body has, where its parameters can
    /// be read without the call around it: `m -> m.toString()`.
    fn lambda_returns(
        &self,
        _written: &Type,
        lambda: &Syn,
        _declared_in: &FileView,
        from: &FileView,
    ) -> Option<Type> {
        let body = lambda.child("body")?;
        if body.kind == "block" {
            return None;
        }
        self.type_of_expression(body, from)
    }

    /// The type of what a declaration declares: a field's or a local's
    /// written type, a method's return type, a record component's type,
    /// with the type parameters of its class filled in.
    pub fn type_of_declaration(&self, declaration: &Found<'_>) -> Option<Type> {
        let node = declaration.node;
        let written = match node.kind.as_str() {
            "method_declaration" => node.child("type").map(type_of_node),
            "catch_formal_parameter" => node
                .child("type")
                .or_else(|| {
                    node.first("catch_type")
                        .and_then(|caught| caught.children.first())
                })
                .map(type_of_node),
            "formal_parameter"
            | "field_declaration"
            | "local_variable_declaration"
            | "resource"
            | "type_pattern" => node.child("type").map(type_of_node),
            // `String... names` is a `String[]`.
            "spread_parameter" => node
                .children
                .iter()
                .find(|child| {
                    child.field.as_deref() == Some("type")
                        || child.kind.ends_with("_type")
                        || child.kind == "type_identifier"
                })
                .map(type_of_node)
                .map(|element| Type {
                    dimensions: element.dimensions + 1,
                    ..element
                }),
            "instanceof_expression" | "lambda_expression" => self.inferred(declaration),
            // A Kotlin lambda's parameter: written, or what the call gives.
            "variable_declaration" => {
                return self.kotlin_lambda_parameter_type(declaration);
            }
            "enum_constant" => Some(Type::named(
                &enclosing_type(&declaration.file.tree, node.start)?.0,
            )),
            "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration" => Some(Type::named(&node.child("name")?.text)),
            _ => node.child("type").map(type_of_node),
        }?;
        let written = if written.name == "var" {
            let inferred = self.inferred(declaration);
            // What a Kotlin initializer builds is named where it is written:
            // `FilePeek` of `val peek = FilePeek()` is the class its file
            // imports, whatever file reads the property.
            match inferred {
                Some(inferred)
                    if features(declaration.file.language)
                        .anchors_inferred_types_at_declaration() =>
                {
                    let mut variables = type_parameter_names(node);
                    for enclosing in path_to(&declaration.file.tree, node.start) {
                        variables.extend(type_parameter_names(enclosing));
                    }
                    self.anchored(inferred, declaration.file, &variables)
                }
                Some(inferred) => inferred,
                None => written,
            }
        } else if features(declaration.file.language).anchors_written_types_at_declaration() {
            // Read where it is written: `Node` in a file importing
            // `org.demo.Node` is that one, wherever the declaration is used.
            let mut variables = type_parameter_names(node);
            for enclosing in path_to(&declaration.file.tree, node.start) {
                variables.extend(type_parameter_names(enclosing));
            }
            self.anchored(written, declaration.file, &variables)
        } else {
            written
        };
        Some(substituted(written, &declaration.bindings))
    }

    /// `written` with the qualifier of the type each name means in `file`,
    /// type variables left as they are.
    fn anchored(&self, mut written: Type, file: &FileView, variables: &[String]) -> Type {
        written.arguments = std::mem::take(&mut written.arguments)
            .into_iter()
            .map(|argument| self.anchored(argument, file, variables))
            .collect();
        if written.qualifier.is_some() || written.name == "?" || variables.contains(&written.name) {
            return written;
        }
        if let Some(found) = self.type_named(&written.name, file) {
            let qualified = self.qualified_type_name(found.file, found.node);
            written.qualifier = qualified
                .rsplit_once('.')
                .map(|(qualifier, _)| qualifier.to_owned());
        }
        written
    }

    /// What a `var` is: the type of the expression it is given. An
    /// `instanceof` pattern is the type it tests for, and a lambda
    /// parameter the type its functional interface gives it.
    fn inferred(&self, declaration: &Found<'_>) -> Option<Type> {
        if declaration.node.kind == "instanceof_expression" {
            return declaration.node.child("right").map(type_of_node);
        }
        if declaration.node.kind == "lambda_expression" {
            return self.lambda_parameter_type(declaration);
        }
        // `for (var name : names)`: what `names` holds.
        if declaration.node.kind == "enhanced_for_statement" {
            let iterated =
                self.type_of_expression(declaration.node.child("value")?, declaration.file)?;
            return self.element_type(&iterated, declaration.file);
        }
        let declarator = declaration
            .node
            .all("variable_declarator")
            .find(|declarator| {
                declarator
                    .child("name")
                    .is_some_and(|name| name.text == declaration.name.text)
            })?;
        let Some(value) = declarator.child("value") else {
            return self.delegated_type(declaration);
        };
        self.type_of_expression(value, declaration.file)
    }

    /// What a Kotlin property delegated to `lazy { … }` is: the type of
    /// the last expression of the lambda.
    fn delegated_type(&self, declaration: &Found<'_>) -> Option<Type> {
        let delegate = declaration.node.first("property_delegate")?;
        let lazy = delegate.children.iter().find(|child| {
            child.kind == "method_invocation"
                && child.child("name").is_some_and(|name| name.text == "lazy")
        })?;
        let lambda = lazy.first("annotated_lambda")?.first("lambda_literal")?;
        let last = lambda.children.iter().rfind(|child| {
            !matches!(child.kind.as_str(), "{" | "}" | "->" | "lambda_parameters")
        })?;
        let last = if last.kind == "expression_statement" {
            first_expression(last)?
        } else {
            last
        };
        self.type_of_expression(last, declaration.file)
    }

    /// What an enhanced `for` takes out of a value of type `iterated`: an
    /// array's element, or the `T` of the `Iterable<T>` it is.
    fn element_type(&self, iterated: &Type, from: &FileView) -> Option<Type> {
        if iterated.dimensions > 0 {
            return Some(Type {
                dimensions: iterated.dimensions - 1,
                ..iterated.clone()
            });
        }
        let declaration = self.of_type(iterated, from)?;
        let iterable = self
            .with_supertypes(&declaration)
            .into_iter()
            .find(|found| found.name.text == "Iterable" && found.file.library)?;
        let parameter = type_parameter_names(iterable.node).into_iter().next()?;
        let element = iterable.bindings.get(&parameter)?.clone();
        // `Iterable<? extends Shape>` gives a `Shape`.
        Some(Type {
            wildcard: None,
            ..element
        })
        .filter(|element| element.name != "?")
    }

    /// The type of `x` in `{ x -> … }`: the one written for it, else the
    /// one the function type the lambda is passed as gives it.
    fn kotlin_lambda_parameter_type(&self, declaration: &Found<'_>) -> Option<Type> {
        let path = path_to(&declaration.file.tree, declaration.node.start);
        let lambda = path
            .iter()
            .rev()
            .find(|node| node.kind == "lambda_literal")?;
        let parameters = lambda.first("lambda_parameters")?;
        let at = parameters
            .children
            .iter()
            .filter(|child| child.kind == "variable_declaration")
            .position(|child| child.start == declaration.node.start)?;
        if let Some(written) = declaration.node.children.iter().find(|child| {
            matches!(
                child.kind.as_str(),
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            )
        }) {
            return Some(type_of_node(written));
        }
        self.lambda_signature(lambda, declaration.file)?
            .into_iter()
            .nth(at)
    }

    /// `it` in a Kotlin lambda written without parameters: the one
    /// parameter of the function type it is passed as.
    fn implicit_lambda_parameter(&self, expression: &Syn, from: &FileView) -> Option<Type> {
        let path = path_to(&from.tree, expression.start);
        let lambda = path.iter().rev().find(|node| {
            node.kind == "lambda_literal" && node.first("lambda_parameters").is_none()
        })?;
        let Some(mut types) = self.lambda_signature(lambda, from) else {
            return self.stdlib_lambda_parameter(lambda, from);
        };
        (types.len() == 1).then(|| types.remove(0))
    }

    /// The parameter types of the function type a Kotlin lambda is passed
    /// as, read from the call it is an argument of: `(Circle) -> Unit` of
    /// `fun each(action: (Circle) -> Unit)`.
    fn lambda_signature(&self, lambda: &Syn, from: &FileView) -> Option<Vec<Type>> {
        // `T.() -> R` has a receiver and no `it`: it has no parameter. In
        // `T.(U) -> R` the receiver is `this` and the parameter is `U`.
        let (receiver, parameters) = self.lambda_function(lambda, from)?;
        (receiver.is_none() || !parameters.is_empty()).then_some(parameters)
    }

    /// The receiver and the parameter types of the function type a Kotlin
    /// lambda is passed as: `Builder` and none for `Builder.() -> Unit`.
    fn lambda_function(&self, lambda: &Syn, from: &FileView) -> Option<(Option<Type>, Vec<Type>)> {
        let path = path_to(&from.tree, lambda.start);
        let index = path.iter().rposition(|node| std::ptr::eq(*node, lambda))?;
        let parent = *path.get(index.checked_sub(1)?)?;
        let call = *path.get(index.checked_sub(2)?)?;
        let position = match parent.kind.as_str() {
            "annotated_lambda" => None,
            "argument_list" => parent
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                .position(|child| child.start == lambda.start),
            _ => return None,
        };
        if call.kind != "method_invocation"
            || (parent.kind == "argument_list" && position.is_none())
        {
            return None;
        }
        let callee = self.invoked(call, from)?;
        let parameters = parameters_of(callee.node);
        let parameter = match position {
            Some(at) => parameters.get(at)?,
            None => parameters.last()?,
        };
        let function = parameter
            .child("type")
            .filter(|written| written.kind == "function_type")?;
        let types = function.first("function_type_parameters")?;
        let is_type = |child: &&Syn| {
            matches!(
                child.kind.as_str(),
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            )
        };
        // The type written before the `.` of `Builder.() -> Unit`.
        let receiver = function
            .children
            .iter()
            .take_while(|child| child.kind != "function_type_parameters")
            .find(is_type)
            .map(|written| substituted(type_of_node(written), &callee.bindings));
        let parameters = types
            .children
            .iter()
            .filter(is_type)
            .map(|child| substituted(type_of_node(child), &callee.bindings))
            .collect();
        Some((receiver, parameters))
    }

    /// The type `this` is without a label where `at` is in a Kotlin file:
    /// the receiver of the nearest lambda written `Builder.() -> Unit`, or
    /// of the extension function around it.
    fn implicit_receiver(&self, file: &FileView, at: Position) -> Option<Type> {
        for ancestor in path_to(&file.tree, at).into_iter().rev() {
            match ancestor.kind.as_str() {
                "lambda_literal" => {
                    if let Some(receiver) = self
                        .lambda_function(ancestor, file)
                        .and_then(|(receiver, _)| receiver)
                    {
                        return Some(receiver);
                    }
                }
                "method_declaration" => {
                    return ancestor.child("receiver").map(type_of_node);
                }
                _ => {}
            }
        }
        None
    }

    /// `it` of a Kotlin lambda passed to a standard library function no
    /// source declares: the element of the collection it is called on
    /// (`filter` of a `List<T>`), or the value itself (`let`, `also`).
    fn stdlib_lambda_parameter(&self, lambda: &Syn, from: &FileView) -> Option<Type> {
        let path = path_to(&from.tree, lambda.start);
        let index = path.iter().rposition(|node| std::ptr::eq(*node, lambda))?;
        let call = *path.get(index.checked_sub(2)?)?;
        if call.kind != "method_invocation" || path.get(index - 1)?.kind != "annotated_lambda" {
            return None;
        }
        let name = call.child("name")?;
        let receiver = match call.child("object") {
            Some(object) => self.type_of_expression(object, from)?,
            None => self.implicit_receiver(from, call.start)?,
        };
        match name.text.as_str() {
            "let" | "also" | "takeIf" | "takeUnless" => Some(receiver),
            "filter" | "filterNot" | "map" | "mapNotNull" | "flatMap" | "forEach" | "onEach"
            | "any" | "all" | "none" | "count" | "first" | "firstOrNull" | "last"
            | "lastOrNull" | "find" | "findLast" | "takeWhile" | "dropWhile" | "partition"
            | "groupBy" | "associateBy" | "associateWith" | "sortedBy" | "sortedByDescending"
            | "maxBy" | "minBy" | "maxByOrNull" | "minByOrNull" | "sumOf" | "distinctBy"
            | "indexOfFirst" | "indexOfLast"
                if receiver.dimensions == 0
                    && matches!(
                        receiver.name.as_str(),
                        "List"
                            | "MutableList"
                            | "Set"
                            | "MutableSet"
                            | "Collection"
                            | "MutableCollection"
                            | "Iterable"
                            | "MutableIterable"
                            | "Sequence"
                    ) =>
            {
                receiver.arguments.into_iter().next()
            }
            _ => None,
        }
    }

    /// The type the functional interface of a lambda gives the parameter
    /// at `declaration`: the single method's parameter in that position.
    fn lambda_parameter_type(&self, declaration: &Found<'_>) -> Option<Type> {
        let lambda = declaration.node;
        let parameters = lambda.child("parameters")?;
        let names: Vec<&Syn> = parameters
            .walk()
            .into_iter()
            .filter(|node| is_identifier(node))
            .collect();
        let at = names
            .iter()
            .position(|named| named.start == declaration.name.start)?;
        let expected = self.expected_type_of(lambda, declaration.file)?;
        let interface = self.of_type(&expected, declaration.file)?;
        let (method, _) = members_of(interface.node)
            .into_iter()
            .find(|(member, _)| member.kind == "method_declaration")?;
        let parameter = parameters_of(method).get(at).copied()?;
        let written = parameter.child("type").map(type_of_node)?;
        Some(substituted(written, &interface.bindings))
    }

    /// The method a lambda implements: the abstract method of the
    /// functional interface it is wanted as (`run` of a `Runnable`).
    pub fn lambda_method<'a>(&'a self, lambda: &Syn, file: &'a FileView) -> Option<Found<'a>> {
        let expected = self.expected_type_of(lambda, file)?;
        let interface = self.of_type(&expected, file)?;
        for owner in self.with_supertypes(&interface) {
            let abstract_method = members_of(owner.node).into_iter().find(|(member, _)| {
                let modifiers = member
                    .first("modifiers")
                    .map(|modifiers| modifiers.text.as_str())
                    .unwrap_or_default();
                member.kind == "method_declaration"
                    && member.child("body").is_none()
                    && !modifiers
                        .split_whitespace()
                        .any(|word| matches!(word, "static" | "default" | "private"))
            });
            if let Some((member, name)) = abstract_method {
                return Some(Found {
                    file: owner.file,
                    node: member,
                    name,
                    bindings: owner.bindings.clone(),
                });
            }
        }
        None
    }

    /// The type of the parameter at `at` of a method or constructor.
    fn parameter_type_at(&self, callee: &Found<'_>, at: usize) -> Option<Type> {
        let parameter = *parameters_of(callee.node).get(at)?;
        let written = parameter.child("type").map(type_of_node)?;
        let mut variables = type_parameter_names(callee.node);
        for enclosing in path_to(&callee.file.tree, callee.node.start) {
            variables.extend(type_parameter_names(enclosing));
        }
        let written = self.anchored(written, callee.file, &variables);
        Some(substituted(written, &callee.bindings))
    }

    /// What an argument of a method call is wanted as, as jdtls reads it:
    /// the type of the parameter at its position of the overload the call
    /// resolves to, the types the other overloads of the name have at that
    /// position (whatever the number of arguments written), and the name of
    /// the first overload declared with a parameter there. One resolution
    /// of the call serves all three.
    pub(crate) fn argument_wanted(
        &self,
        expression: &Syn,
        file: &FileView,
    ) -> Option<ArgumentWanted> {
        let path = path_to(&file.tree, expression.start);
        let list = path.iter().rposition(|node| node.kind == "argument_list")?;
        let call = path.get(list.checked_sub(1)?)?;
        if call.kind != "method_invocation" {
            return None;
        }
        let at = path[list]
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .position(|argument| {
                argument.start == expression.start && argument.end == expression.end
            })?;
        let callee = self.invoked(call, file)?;
        let own = self.parameter_type_at(&callee, at);
        let mut wanted = ArgumentWanted {
            own,
            others: Vec::new(),
            name: None,
        };
        let owner = path_to(&callee.file.tree, callee.node.start)
            .into_iter()
            .rev()
            .find(|node| is_type_declaration(node))
            .and_then(|node| self.declared(callee.file, node));
        let Some(owner) = owner else {
            return Some(wanted);
        };
        let mut overloads = Vec::new();
        self.members_named(&owner, &callee.name.text, &mut overloads, &mut 0);
        for overload in overloads
            .iter()
            .filter(|overload| overload.node.kind == "method_declaration")
        {
            let overload = Found {
                bindings: callee.bindings.clone(),
                ..overload.clone()
            };
            if wanted.name.is_none()
                && let Some(parameter) = parameters_of(overload.node).get(at)
                && let Some(name) = parameter.child("name")
            {
                wanted.name = Some(name.text.clone());
            }
            if let Some(found) = self.parameter_type_at(&overload, at)
                && wanted.own.as_ref().map(Type::written) != Some(found.written())
                && !wanted
                    .others
                    .iter()
                    .any(|known| known.written() == found.written())
            {
                wanted.others.push(found);
            }
        }
        Some(wanted)
    }

    /// The type an expression is wanted as: what the method it is returned
    /// from returns, or what the variable it is assigned to is declared as.
    pub(crate) fn expected_type_of(&self, expression: &Syn, file: &FileView) -> Option<Type> {
        let path = path_to(&file.tree, expression.start);
        for (index, ancestor) in path.iter().enumerate().rev() {
            match ancestor.kind.as_str() {
                // A statement of a block (the body of a lambda assigned to a
                // variable, a class body of an anonymous class) is wanted as
                // nothing: the variable it sits in is not what it yields.
                "block" | "class_body" => return None,
                // An argument is wanted as the parameter it is passed to.
                "argument_list" => {
                    let arguments: Vec<&Syn> = ancestor
                        .children
                        .iter()
                        .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                        .collect();
                    let at = arguments.iter().position(|argument| {
                        argument.start == expression.start && argument.end == expression.end
                    })?;
                    let call = *path.get(index.checked_sub(1)?)?;
                    let callee = match call.kind.as_str() {
                        "method_invocation" => self.invoked(call, file),
                        "object_creation_expression" => self.created(call, file),
                        "explicit_constructor_invocation" => self.chained(call, file),
                        _ => None,
                    }?;
                    return self.parameter_type_at(&callee, at);
                }
                // Whatever stands in a condition is wanted as a `boolean`,
                // as JDT reads it: `if (text.c|(…) == c)` ranks `contains`
                // first.
                "parenthesized_expression"
                    if expression.kind != "lambda_expression"
                        && index > 0
                        && matches!(
                            path[index - 1].kind.as_str(),
                            "if_statement" | "while_statement" | "do_statement"
                        )
                        && path[index - 1]
                            .child("condition")
                            .is_some_and(|condition| std::ptr::eq(condition, *ancestor)) =>
                {
                    return Some(Type::named("boolean"));
                }
                // The right side of `node = node.|` is wanted as what the
                // left side is.
                "assignment_expression" => {
                    let left = ancestor.child("left")?;
                    let right = ancestor.child("right")?;
                    if ancestor
                        .child("operator")
                        .is_some_and(|operator| operator.text != "=")
                        || right.start != expression.start
                        || right.end != expression.end
                    {
                        return None;
                    }
                    return self.type_of_expression(left, file);
                }
                "return_statement" => {
                    let method = path
                        .iter()
                        .rev()
                        .find(|node| node.kind == "method_declaration")?;
                    return method.child("type").map(type_of_node);
                }
                "variable_declarator" => {
                    let declaration = path.iter().rev().find(|node| {
                        matches!(
                            node.kind.as_str(),
                            "local_variable_declaration" | "field_declaration"
                        )
                    })?;
                    return declaration.child("type").map(type_of_node);
                }
                _ => {}
            }
        }
        None
    }

    /// The declaration of a type, by the type as written.
    /// What declares the members of an expression's type, read where the
    /// expression is written: a type, or a type variable in scope there
    /// (`E e` of `<E extends Enum<E> & EnumIf<V>>`), whose members are
    /// its bounds'.
    fn members_holder<'a>(
        &'a self,
        receiver: &Type,
        from: &'a FileView,
        at: Position,
    ) -> Option<Found<'a>> {
        self.of_type(receiver, from).or_else(|| {
            let variable = receiver.qualifier.is_none()
                && receiver.arguments.is_empty()
                && receiver.dimensions == 0;
            variable
                .then(|| self.name_in_scope(&receiver.name, from, at))
                .flatten()
                .filter(|found| found.node.kind == "type_parameter")
        })
    }

    pub fn of_type<'a>(&'a self, written: &Type, from: &'a FileView) -> Option<Found<'a>> {
        let qualified = written
            .qualifier
            .as_ref()
            .and_then(|qualifier| self.type_named(&format!("{qualifier}.{}", written.name), from));
        // A name qualified by a package (`org.codehaus.jettison.json.JSONArray`)
        // is that package's type or none: not another type of its simple
        // name (fastjson's JSONArray) when the package is not on the
        // classpath. One qualified by a type (`Map.Entry`) may be a member
        // the type inherits, found by its simple name.
        let by_package = written
            .qualifier
            .as_deref()
            .and_then(|qualifier| qualifier.chars().next())
            .is_some_and(char::is_lowercase);
        let mut declaration = match qualified {
            Some(declaration) => declaration,
            None if by_package => return None,
            None => self.type_named(&written.name, from)?,
        };
        declaration.bindings = bound(declaration.node, &written.arguments);
        // A bare `?` stands for its parameter's bound, as javac captures
        // it: `Builder<?, ?>` of `Builder<C extends X, B extends Builder<C, B>>`
        // has an `X` and a `Builder`.
        let captured: Vec<(String, Type)> = declaration
            .bindings
            .iter()
            .filter(|(_, given)| {
                given.name == "?" && given.wildcard.is_none() && given.arguments.is_empty()
            })
            .filter_map(|(name, _)| Some((name.clone(), erased_bound(declaration.node, name)?)))
            .collect();
        for (name, bound) in captured {
            let bound = self.anchored(bound, declaration.file, &[]);
            declaration.bindings.insert(name, bound);
        }
        Some(declaration)
    }

    /// What a call returns where it is a type variable nothing binds: the
    /// erasure of its bound, as javac reads the raw type's member. `B
    /// name(String)` of a raw `Builder<C, B extends Builder<C, B>>` is a
    /// `Builder`.
    fn unbound_variable_erased(&self, method: &Found<'_>, returned: Type) -> Type {
        if returned.qualifier.is_some()
            || !returned.arguments.is_empty()
            || method.bindings.contains_key(&returned.name)
        {
            return returned;
        }
        let written = method.node.child("type").map(type_of_node);
        if written.is_none_or(|written| {
            written.name != returned.name || written.dimensions != returned.dimensions
        }) {
            return returned;
        }
        // A member Lombok generates sits at its annotation, outside the
        // builder class declaring it: that class is found as the one whose
        // body holds the member.
        let holder = method
            .node
            .is_generated()
            .then(|| {
                nested_types(&method.file.tree)
                    .into_iter()
                    .rev()
                    .find(|declaration| {
                        declaration.child("body").is_some_and(|body| {
                            body.children
                                .iter()
                                .any(|member| std::ptr::eq(member, method.node))
                        })
                    })
            })
            .flatten();
        let declaring = std::iter::once(method.node)
            .chain(holder)
            .chain(
                path_to(&method.file.tree, method.node.start)
                    .into_iter()
                    .rev(),
            )
            .find(|node| type_parameter_names(node).contains(&returned.name));
        let Some(bound) = declaring.and_then(|node| erased_bound(node, &returned.name)) else {
            return returned;
        };
        let mut erased = self.anchored(bound, method.file, &[]);
        erased.dimensions = returned.dimensions;
        erased
    }

    /// The type the cursor's own class is, as a declaration.
    pub fn enclosing<'a>(&'a self, file: &'a FileView, at: Position) -> Option<Found<'a>> {
        let path = path_to(&file.tree, at);
        let innermost = path
            .iter()
            .rev()
            .find(|node| is_type_declaration(node) || is_anonymous_class(node))?;
        if is_anonymous_class(innermost) {
            return Some(Found {
                file,
                node: innermost,
                name: innermost.child("type")?,
                bindings: Bindings::new(),
            });
        }
        self.declared(file, innermost)
    }

    /// What `name` is where the cursor is: the nearest local, parameter or
    /// pattern variable declared before it, else a field of the class or
    /// of a class above it, else a type.
    pub fn name_in_scope<'a>(
        &'a self,
        name: &str,
        file: &'a FileView,
        at: Position,
    ) -> Option<Found<'a>> {
        let path = path_to(&file.tree, at);
        for ancestor in path.iter().rev() {
            for (declaration, identifier) in locals_of(ancestor) {
                let before_the_cursor = identifier.start <= at;
                if identifier.text == name && before_the_cursor {
                    return Some(Found {
                        file,
                        node: declaration,
                        name: identifier,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        for ancestor in path.iter().rev() {
            let parameters = ancestor
                .child("type_parameters")
                .map(|parameters| parameters.all("type_parameter").collect::<Vec<_>>())
                .unwrap_or_default();
            for parameter in parameters {
                let named = parameter.first("type_identifier");
                if let Some(named) = named.filter(|named| named.text == name) {
                    return Some(Found {
                        file,
                        node: parameter,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        for ancestor in path.iter().rev() {
            let Some(of) = self.member_scope(file, ancestor) else {
                continue;
            };
            // A constructor is called by `new` or `this(…)`, never named:
            // the class's own name there is the class.
            let member = self
                .member(&of, name, None)
                .filter(|member| !is_constructor(member.node));
            if let Some(member) = member {
                return Some(member);
            }
        }
        if let Some(found) = self.statically_imported(name, file) {
            return Some(found);
        }
        self.type_named(name, file)
    }

    /// What declares the members a name inside `node` may mean: a type,
    /// an anonymous class, an enum constant's own body.
    fn member_scope<'a>(&'a self, file: &'a FileView, node: &'a Syn) -> Option<Found<'a>> {
        let declares_members = (node.kind == "enum_constant" && node.child("body").is_some())
            || matches!(
                node.kind.as_str(),
                "class_declaration"
                    | "record_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
            );
        let name = if is_anonymous_class(node) {
            node.child("type")?
        } else if declares_members {
            node.child("name")?
        } else {
            return None;
        };
        Some(Found {
            file,
            node,
            name,
            bindings: Bindings::new(),
        })
    }

    /// The member of a type a Kotlin file imports by name
    /// (`import com.google.protobuf.Internal.getDefaultInstance`).
    fn imported_member<'a>(
        &'a self,
        name: &str,
        call: Option<(&Syn, &FileView)>,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        imports(from)
            .into_iter()
            .filter(|import| !import.wildcard && !import.is_static && import.visible_name() == name)
            .find_map(|import| {
                let owner = self
                    .type_named(import.qualifier(), from)
                    .filter(|owner| is_type_declaration(owner.node))?;
                self.member(&owner, import.last_segment(), call)
            })
    }

    /// A member a `import static` names, by the type it is imported from.
    fn statically_imported<'a>(&'a self, name: &str, from: &'a FileView) -> Option<Found<'a>> {
        imports(from)
            .into_iter()
            .filter(|import| import.is_static)
            .find_map(|import| {
                let (owner, member) = if import.wildcard {
                    (import.name.clone(), name.to_owned())
                } else {
                    (
                        import.qualifier().to_owned(),
                        import.last_segment().to_owned(),
                    )
                };
                if member != name {
                    return None;
                }
                let declaration = self.type_named(&owner, from)?;
                self.member(&declaration, name, None)
            })
    }

    /// What a call calls. With a receiver, a member of its type or, where
    /// the language has them, an extension of it (`list.first()`); without
    /// one, a member of the class around it, else a top-level function
    /// (`println(…)`), else — where the language calls a class to create
    /// one — that class's constructor.
    pub fn invoked<'a>(&'a self, call: &'a Syn, file: &'a FileView) -> Option<Found<'a>> {
        let name = call.child("name")?;
        let arguments = call.child("arguments");
        let passed = arguments.map(|at| (at, file));
        if let Some(object) = call.child("object") {
            let Some(receiver) = self.type_of_expression(object, file) else {
                // `Circle.Companion.unit()`, `Registry.INSTANCE.register()`:
                // Java calls a Kotlin companion's or object's function through
                // the field it is compiled to.
                if interop::reads_singleton_fields(file.language)
                    && let Some(singleton) = self.kotlin_singleton(object, file)
                {
                    return self.member(&singleton, &name.text, passed);
                }
                // `ShapesKt.unitCircle()`: a Kotlin top-level function,
                // through the class its file is compiled to.
                if interop::calls_through_facade_classes(file.language)
                    && let Some(function) =
                        self.facade_function(object, &name.text, arguments, file)
                {
                    return Some(function);
                }
                // `org.jsoup.parser.Tag.valueOf(…)`: a type named in full.
                let written: String = object.text.split_whitespace().collect();
                let owner = self.dotted_type(object, file).filter(|found| {
                    is_type_declaration(found.node)
                        && self.qualified_type_name(found.file, found.node) == written
                })?;
                return self.member(&owner, &name.text, passed);
            };
            let owner = self.members_holder(&receiver, file, object.start);
            let member = owner
                .as_ref()
                .and_then(|owner| self.member(owner, &name.text, passed));
            // What every enum has from `Enum`, every class from `Object`.
            let inherited = || {
                if !features(file.language).finds_object_members_implicitly()
                    || receiver.dimensions > 0
                {
                    return None;
                }
                let owner = owner.as_ref()?;
                let from_enum = (owner.node.kind == "enum_declaration")
                    .then(|| self.type_named("java.lang.Enum", file))
                    .flatten()
                    .and_then(|declaration| self.member(&declaration, &name.text, passed));
                from_enum.or_else(|| {
                    let object = self.type_named("java.lang.Object", file)?;
                    self.member(&object, &name.text, passed)
                })
            };
            return member
                .or_else(inherited)
                .or_else(|| self.extension(&receiver, &name.text, arguments, file));
        }
        // The types around the call, innermost first, then what `import
        // static` brings, then `Object`'s.
        let mut member = None;
        if !features(file.language).has_implicit_receivers() {
            for ancestor in path_to(&file.tree, name.start).iter().rev() {
                if let Some(scope) = self.member_scope(file, ancestor)
                    && let Some(found) = self
                        .member(&scope, &name.text, passed)
                        .filter(|found| !is_constructor(found.node))
                {
                    member = Some(found);
                    break;
                }
            }
            member = member
                .or_else(|| self.statically_imported(&name.text, file))
                .or_else(|| {
                    let object = self.type_named("java.lang.Object", file)?;
                    self.member(&object, &name.text, passed)
                });
        } else {
            // The receivers around the call, innermost first: a lambda
            // written `Builder.() -> Unit`, the type an extension extends,
            // the class.
            for ancestor in path_to(&file.tree, name.start).iter().rev() {
                let receiver = match ancestor.kind.as_str() {
                    "lambda_literal" => self
                        .lambda_function(ancestor, file)
                        .and_then(|(receiver, _)| receiver),
                    "method_declaration" => ancestor.child("receiver").map(type_of_node),
                    _ => None,
                };
                let found = match receiver {
                    Some(receiver) => self
                        .members_holder(&receiver, file, name.start)
                        .and_then(|owner| self.member(&owner, &name.text, passed)),
                    None if is_type_declaration(ancestor) || is_anonymous_class(ancestor) => self
                        .enclosing(file, ancestor.start)
                        .filter(|owner| std::ptr::eq(owner.node, *ancestor))
                        .and_then(|owner| self.member(&owner, &name.text, passed)),
                    None => None,
                };
                if found.is_some() {
                    member = found;
                    break;
                }
            }
        }
        if member.is_some() || !features(file.language).has_top_level_functions() {
            return member;
        }
        let candidates = self.functions_named(&name.text, file, None);
        if let Some(function) = self.chosen(candidates, arguments, file) {
            return Some(function);
        }
        // `import org.demo.Util.make`: a member of a class or object, named
        // by its import.
        if let Some(imported) = self.imported_member(&name.text, passed, file) {
            return Some(imported);
        }
        let class = self.type_named(&name.text, file)?;
        let constructor = self.member(&class, &class.name.text, passed);
        constructor.or(Some(class))
    }

    /// The Kotlin singleton a Java expression reads through the static
    /// field it is compiled to: `Circle.Companion` (or the companion's own
    /// name) is the class's companion object, `Registry.INSTANCE` the
    /// `object Registry` itself.
    fn kotlin_singleton<'a>(&'a self, access: &Syn, from: &'a FileView) -> Option<Found<'a>> {
        if access.kind != "field_access" {
            return None;
        }
        let field = access.child("field")?;
        let written: String = access.child("object")?.text.split_whitespace().collect();
        let owner = self.type_named(&written, from).filter(|owner| {
            interop::is_singleton_field_owner(from.language, owner.file.language)
                && is_type_declaration(owner.node)
        })?;
        if field.text == "INSTANCE" && owner.node.first("object").is_some() {
            return Some(owner);
        }
        let body = owner.node.child("body")?;
        body.children
            .iter()
            .filter(|child| child.kind == "companion_object")
            .find_map(|companion| {
                let named = companion
                    .first("identifier")
                    .or_else(|| companion.first("type_identifier"));
                let name = named.map_or("Companion", |named| named.text.as_str());
                (name == field.text).then(|| Found {
                    file: owner.file,
                    node: companion,
                    name: named
                        .or_else(|| companion.first("companion"))
                        .unwrap_or(companion),
                    bindings: Bindings::new(),
                })
            })
    }

    /// The getter a Kotlin property read of a Java class means: `radius`
    /// of `getRadius()`. (`isEmpty` reads `isEmpty()` by its own name.)
    fn java_getter<'a>(
        &'a self,
        owner: &Found<'a>,
        property: &str,
        from: &FileView,
    ) -> Option<Found<'a>> {
        // The getter is a Java method: of the owner, or of a supertype of a
        // Kotlin class or of a type variable's bound.
        if !interop::reads_getters_as_properties(from.language) {
            return None;
        }
        let mut characters = property.chars();
        let first = characters.next().filter(|first| first.is_lowercase())?;
        let getter = format!("get{}{}", first.to_uppercase(), characters.as_str());
        let mut found = Vec::new();
        self.members_named(owner, &getter, &mut found, &mut 0);
        found.into_iter().find(|candidate| {
            interop::reads_getter_as_property(from.language, candidate.file.language)
                && candidate.node.kind == "method_declaration"
                && parameters_of(candidate.node).is_empty()
        })
    }

    /// The Kotlin top-level function `name` a Java call through a file's
    /// class (`ShapesKt`, or `com.demo.ShapesKt` in full) means.
    fn facade_function<'a>(
        &'a self,
        object: &Syn,
        name: &str,
        arguments: Option<&Syn>,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if !matches!(
            object.kind.as_str(),
            "identifier" | "field_access" | "scoped_identifier"
        ) {
            return None;
        }
        let written: String = object.text.split_whitespace().collect();
        let (package, class) = match written.rsplit_once('.') {
            Some((package, class)) => (vec![package.to_owned()], class.to_owned()),
            None => (self.packages_seen(from, Some(&written)), written),
        };
        let mut candidates = Vec::new();
        for file in self
            .every_file()
            .filter(|file| interop::has_facade_class(file.language))
        {
            if !package.contains(&self.package(file).unwrap_or_default())
                || facade_class_name(file).as_deref() != Some(class.as_str())
            {
                continue;
            }
            for function in
                top_level_functions(file).filter(|function| function.child("receiver").is_none())
            {
                if let Some(named) = function.child("name").filter(|named| named.text == name) {
                    candidates.push(Found {
                        file,
                        node: function,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        self.chosen(candidates, arguments, from)
    }

    /// Whether a field access is `length` of an array.
    pub fn is_array_length(&self, access: &Syn, file: &FileView) -> bool {
        access.kind == "field_access"
            && access
                .child("field")
                .is_some_and(|field| field.text == "length")
            && access
                .child("object")
                .and_then(|object| self.type_of_expression(object, file))
                .is_some_and(|written| written.dimensions > 0)
    }

    /// The cursor on the `length` of an array: the field access.
    pub fn array_length_at(&self, uri: &Url, at: Position) -> bool {
        let Some(file) = self.file(uri) else {
            return false;
        };
        let Some(name) = identifier_at(&file.tree, at).filter(|name| name.text == "length") else {
            return false;
        };
        let path = path_to(&file.tree, name.start);
        path.iter().rev().nth(1).is_some_and(|access| {
            access
                .child("field")
                .is_some_and(|field| field.start == name.start)
                && self.is_array_length(access, file)
        })
    }

    /// Where jdtls finds an array's `length` read: the name of each method,
    /// constructor or field of the workspace that reads one.
    pub fn array_length_readers(&self) -> Vec<(&Url, &Syn)> {
        let mut readers = Vec::new();
        for file in self
            .files
            .iter()
            .filter(|file| !file.library && features(file.language).has_array_length_field())
        {
            if !file.text.contains(".length") {
                continue;
            }
            for access in file.tree.walk() {
                if !self.is_array_length(access, file) {
                    continue;
                }
                let path = path_to(&file.tree, access.start);
                let member = path.iter().rev().find_map(|node| match node.kind.as_str() {
                    "method_declaration"
                    | "constructor_declaration"
                    | "compact_constructor_declaration" => node.child("name"),
                    "variable_declarator"
                        if path.iter().any(|outer| outer.kind == "field_declaration")
                            && !path.iter().any(|inner| is_callable(inner)) =>
                    {
                        node.child("name")
                    }
                    _ => None,
                });
                if let Some(member) = member
                    && !readers.iter().any(|(uri, named): &(&Url, &Syn)| {
                        **uri == file.uri && named.start == member.start
                    })
                {
                    readers.push((&file.uri, member));
                }
            }
        }
        readers
    }

    /// The constructor `new Circle(…)` calls, else — for a class that
    /// declares none — the class itself, standing for its default one.
    pub fn created<'a>(&'a self, creation: &'a Syn, file: &'a FileView) -> Option<Found<'a>> {
        let created = creation.child("type")?;
        // `new Token.Character()` is Token's `Character`, not java.lang's.
        let declaration = self.of_type(&type_of_node(created), file)?;
        let arguments = creation.child("arguments").map(|at| (at, file));
        let constructor = self.member(&declaration, &declaration.name.text, arguments);
        // A record's canonical constructor, which it does not write, is not
        // one of fewer parameters it does.
        if declaration.node.kind == "record_declaration"
            && let Some(written) = &constructor
            && written.node.kind == "constructor_declaration"
        {
            let given = creation.child("arguments").map_or(0, |arguments| {
                arguments
                    .children
                    .iter()
                    .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                    .count()
            });
            if given != parameters_of(written.node).len()
                && given == components_of(declaration.node).len()
            {
                return Some(declaration);
            }
        }
        constructor.or(Some(declaration))
    }

    /// The constructor `super(…)` or `this(…)` calls, else the class it
    /// would be in.
    pub fn chained<'a>(&'a self, invocation: &'a Syn, file: &'a FileView) -> Option<Found<'a>> {
        let enclosing = self.enclosing(file, invocation.start)?;
        let declaration = if invocation.child("constructor")?.kind == "super" {
            self.supertype_of(&enclosing)?
        } else {
            enclosing
        };
        let arguments = invocation.child("arguments").map(|at| (at, file));
        let constructor = self.member(&declaration, &declaration.name.text, arguments);
        constructor.or(Some(declaration))
    }

    /// The one of several declarations a call's arguments pick, else the
    /// first.
    fn chosen<'a>(
        &'a self,
        candidates: Vec<Found<'a>>,
        arguments: Option<&Syn>,
        from: &FileView,
    ) -> Option<Found<'a>> {
        let mut candidates = candidates;
        // A Kotlin `expect` declaration stands for the platform's `actual`.
        candidates.sort_by_key(|candidate| is_expected(candidate.node));
        if candidates.len() > 1
            && let Some(chosen) = self.overload(&candidates, arguments, from)
        {
            return Some(chosen);
        }
        // Where the overloads cannot be told apart, one that takes as many
        // arguments as are given, else the first.
        if let Some(arguments) = arguments {
            let given = arguments
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                .count();
            if let Some(at) = candidates
                .iter()
                .position(|candidate| parameters_of(candidate.node).len() == given)
            {
                return Some(candidates.swap_remove(at));
            }
        }
        candidates.into_iter().next()
    }

    /// The extension called `name` a value of type `receiver` has: one
    /// declared on its type before one declared on a supertype, and that
    /// before one declared on any type (`fun <T> T.also(…)`). Its type
    /// parameters are bound by the receiver: `first` of a `List<String>`
    /// returns a `String`.
    fn extension<'a>(
        &'a self,
        receiver: &Type,
        name: &str,
        arguments: Option<&Syn>,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if !features(from.language).has_top_level_functions() {
            return None;
        }
        let family = self
            .of_type(receiver, from)
            .map(|owner| self.with_supertypes(&owner))
            .unwrap_or_default();
        let anywhere = family.len() + 1;
        let mut receivers: Vec<String> = family
            .iter()
            .map(|member| member.name.text.clone())
            .collect();
        receivers.extend([receiver.name.clone(), "Any".to_owned(), "*".to_owned()]);
        let mut ranked: Vec<(usize, Found<'a>)> = Vec::new();
        for candidate in self.functions_named(name, from, Some(&receivers)) {
            let Some(written) = candidate.node.child("receiver").map(type_of_node) else {
                continue;
            };
            let introduced = type_parameter_names(candidate.node);
            let mut bindings = Bindings::new();
            let distance = if introduced.contains(&written.name) {
                bindings.insert(written.name.clone(), receiver.clone());
                anywhere
            } else if written.name == "Any" {
                anywhere
            } else if let Some(at) = family
                .iter()
                .position(|member| member.name.text == written.name)
            {
                let declared = type_parameter_names(family[at].node);
                for (index, argument) in written.arguments.iter().enumerate() {
                    let bound = declared
                        .get(index)
                        .and_then(|parameter| family[at].bindings.get(parameter));
                    if let Some(bound) = bound.filter(|_| introduced.contains(&argument.name)) {
                        bindings.insert(argument.name.clone(), bound.clone());
                    }
                }
                at
            } else if family.is_empty() && written.name == receiver.name {
                0
            } else {
                continue;
            };
            ranked.push((
                distance,
                Found {
                    bindings,
                    ..candidate
                },
            ));
        }
        let nearest = ranked.iter().map(|(distance, _)| *distance).min()?;
        let candidates = ranked
            .into_iter()
            .filter(|(distance, _)| *distance == nearest)
            .map(|(_, found)| found)
            .collect();
        self.chosen(candidates, arguments, from)
    }

    /// The Kotlin extension property `name` a value of type `receiver`
    /// has, where the file at `from` sees it (`val Circle.diameter`): one
    /// declared on its type or the nearest of its supertypes.
    fn extension_property<'a>(
        &'a self,
        receiver: &Type,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if !features(from.language).has_extension_properties() {
            return None;
        }
        let mut receivers: Vec<String> = self
            .of_type(receiver, from)
            .map(|owner| {
                self.with_supertypes(&owner)
                    .iter()
                    .map(|member| member.name.text.clone())
                    .collect()
            })
            .unwrap_or_default();
        if !receivers.contains(&receiver.name) {
            receivers.insert(0, receiver.name.clone());
        }
        receivers.push("Any".to_owned());
        let packages = self.packages_seen(from, Some(name));
        let mut best: Option<(usize, Found<'a>)> = None;
        // The libraries' files declaring an extension of one of those types
        // by that name, read now.
        let mut library_files: Vec<&'a FileView> = Vec::new();
        if let Some(libraries) = &self.libraries {
            for receiver in receivers.iter().map(String::as_str).chain(["*"]) {
                for candidate in libraries.declaring_function(&extension_key(receiver, name)) {
                    if packages.contains(&candidate.package)
                        && let Some(file) = self.library_file(&candidate)
                    {
                        library_files.push(file);
                    }
                }
            }
        }
        for file in std::iter::once(from)
            .chain(self.every_file())
            .chain(library_files)
        {
            let seen = std::ptr::eq(file, from)
                || (features(file.language).has_extension_properties()
                    && packages.contains(&self.package(file).unwrap_or_default()));
            if !seen || (!std::ptr::eq(file, from) && file.uri == from.uri) {
                continue;
            }
            for declaration in file
                .tree
                .children
                .iter()
                .filter(|node| node.kind == "field_declaration")
            {
                let Some(written) = declaration.child("receiver").map(type_of_node) else {
                    continue;
                };
                let named = declaration
                    .all("variable_declarator")
                    .find_map(|declarator| {
                        declarator
                            .child("name")
                            .filter(|declared| declared.text == name)
                    });
                let (Some(named), Some(rank)) = (
                    named,
                    receivers.iter().position(|known| *known == written.name),
                ) else {
                    continue;
                };
                if best.as_ref().is_none_or(|(nearest, _)| rank < *nearest) {
                    best = Some((
                        rank,
                        Found {
                            file,
                            node: declaration,
                            name: named,
                            bindings: Bindings::new(),
                        },
                    ));
                }
            }
        }
        best.map(|(_, found)| found)
    }

    /// The top-level functions called `name` the file at `from` sees: its
    /// own, then those of its package, of what it imports and of its
    /// language's default imports, in the workspace and in its libraries.
    /// With `receivers`, the extensions of those types (`*` for one
    /// declared on its own type parameter), else the functions that extend
    /// nothing.
    fn functions_named<'a>(
        &'a self,
        name: &str,
        from: &'a FileView,
        receivers: Option<&[String]>,
    ) -> Vec<Found<'a>> {
        let extensions = receivers.is_some();
        let packages = self.packages_seen(from, Some(name));
        let mut found = Vec::new();
        let mut read: Vec<&Url> = Vec::new();
        let mut collect = |file: &'a FileView, found: &mut Vec<Found<'a>>| {
            if read.contains(&&file.uri) {
                return;
            }
            read.push(&file.uri);
            for function in top_level_functions(file) {
                if function.child("receiver").is_some() != extensions {
                    continue;
                }
                if let Some(named) = function.child("name").filter(|named| named.text == name) {
                    found.push(Found {
                        file,
                        node: function,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        };
        collect(from, &mut found);
        for file in self.every_file() {
            let package = self.package(file).unwrap_or_default();
            if file.language == from.language && packages.contains(&package) {
                collect(file, &mut found);
            }
        }
        if let Some(libraries) = &self.libraries {
            let candidates: Vec<LibraryFile> = match receivers {
                Some(receivers) => receivers
                    .iter()
                    .flat_map(|receiver| {
                        libraries.declaring_function(&extension_key(receiver, name))
                    })
                    .collect(),
                None => libraries.declaring_function(name),
            };
            for package in &packages {
                let wanted: Vec<LibraryFile> = candidates
                    .iter()
                    .filter(|candidate| candidate.package == *package)
                    .cloned()
                    .collect();
                for candidate in wanted {
                    if let Some(file) = self.library_file(&candidate) {
                        collect(file, &mut found);
                    }
                }
            }
        }
        found
    }
}

impl Snapshot {
    /// The packages whose top-level declarations the file at `from` sees
    /// without qualifying them: its own, those it imports on demand, its
    /// language's default imports and, for `name`, the package an import
    /// of that name imports it from. Every import counts when no name is
    /// asked for.
    fn packages_seen(&self, from: &FileView, name: Option<&str>) -> Vec<String> {
        let mut packages = vec![self.package(from).unwrap_or_default()];
        for import in imports(from) {
            let names_it = name.is_none_or(|name| import.last_segment() == name);
            if import.wildcard {
                packages.push(import.name.clone());
            } else if names_it {
                packages.push(import.qualifier().to_owned());
            }
        }
        packages.extend(
            features(from.language)
                .implicit_packages()
                .iter()
                .map(|package| (*package).to_owned()),
        );
        packages
    }

    /// The names of the extensions starting with `prefix` a value of type
    /// `receiver` has, where the file at `from` sees them: `first`, `map`
    /// of a `List`.
    pub fn extension_names(&self, receiver: &Type, prefix: &str, from: &FileView) -> Vec<String> {
        if !features(from.language).has_top_level_functions() {
            return Vec::new();
        }
        let mut receivers: Vec<String> = self
            .of_type(receiver, from)
            .map(|owner| {
                self.with_supertypes(&owner)
                    .iter()
                    .map(|member| member.name.text.clone())
                    .collect()
            })
            .unwrap_or_default();
        receivers.extend([receiver.name.clone(), "Any".to_owned(), "*".to_owned()]);
        let packages = self.packages_seen(from, None);
        let mut names: Vec<String> = Vec::new();
        for file in self.every_file() {
            let seen =
                file.uri == from.uri || packages.contains(&self.package(file).unwrap_or_default());
            if !seen || file.library {
                continue;
            }
            for function in top_level_functions(file) {
                let (Some(written), Some(named)) =
                    (function.child("receiver"), function.child("name"))
                else {
                    continue;
                };
                let written = type_of_node(written);
                let key = if type_parameter_names(function).contains(&written.name) {
                    "*".to_owned()
                } else {
                    written.name
                };
                if receivers.contains(&key)
                    && named.text.starts_with(prefix)
                    && !names.contains(&named.text)
                {
                    names.push(named.text.clone());
                }
            }
        }
        if let Some(libraries) = &self.libraries {
            for receiver in &receivers {
                for (key, files) in libraries.functions_starting(&extension_key(receiver, prefix)) {
                    let name = key.split_once('.').map_or(key.as_str(), |(_, name)| name);
                    let seen = files.iter().any(|file| packages.contains(&file.package));
                    if seen && !names.iter().any(|known| known == name) {
                        names.push(name.to_owned());
                    }
                }
            }
        }
        names
    }

    /// The names of the top-level functions starting with `prefix` the
    /// file at `from` sees in its libraries: `println` of `prin`. Nothing
    /// is offered before a name is begun.
    pub fn function_names(&self, prefix: &str, from: &FileView) -> Vec<String> {
        let libraries = self.libraries.as_ref();
        if prefix.is_empty() || !features(from.language).has_top_level_functions() {
            return Vec::new();
        }
        let packages = self.packages_seen(from, None);
        let mut names: Vec<String> = Vec::new();
        for file in self.every_file().filter(|file| !file.library) {
            if !packages.contains(&self.package(file).unwrap_or_default()) {
                continue;
            }
            for function in
                top_level_functions(file).filter(|function| function.child("receiver").is_none())
            {
                if let Some(named) = function
                    .child("name")
                    .filter(|named| named.text.starts_with(prefix))
                    && !names.contains(&named.text)
                {
                    names.push(named.text.clone());
                }
            }
        }
        for (key, files) in libraries
            .map(|libraries| libraries.functions_starting(prefix))
            .unwrap_or_default()
        {
            let seen = files.iter().any(|file| packages.contains(&file.package));
            if !key.contains('.') && seen && !names.contains(&key) {
                names.push(key);
            }
        }
        names
    }
}

/// Whether a declaration is a Kotlin `expect` one, whose body is its
/// platform's `actual` declaration.
/// Whether `member` is a private field of a Java class that the Kotlin file
/// `from` reads by name: it is not the field, but the getter, that it means.
fn is_private_java_field(member: &Found<'_>, from: &FileView) -> bool {
    interop::reads_getter_as_property(from.language, member.file.language)
        && member.node.kind == "field_declaration"
        && member.node.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "private")
        })
}

fn is_expected(declaration: &Syn) -> bool {
    declaration
        .children
        .iter()
        .filter(|child| child.kind == "modifiers")
        .any(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "expect")
        })
}

/// The functions declared at the top of a file, outside any type.
/// The Kotlin properties a Java accessor call may mean: `radius` of
/// `getRadius`, `isEmpty` of `isEmpty`, `label` or `isLabel` of
/// `setLabel`.
fn kotlin_properties_of_accessor(name: &str) -> Vec<String> {
    let decapitalized = |rest: &str| {
        let mut characters = rest.chars();
        characters
            .next()
            .filter(|first| first.is_uppercase())
            .map(|first| format!("{}{}", first.to_lowercase(), characters.as_str()))
    };
    if let Some(rest) = name.strip_prefix("get") {
        return decapitalized(rest).into_iter().collect();
    }
    if name
        .strip_prefix("is")
        .is_some_and(|rest| rest.starts_with(char::is_uppercase))
    {
        return vec![name.to_owned()];
    }
    if let Some(rest) = name.strip_prefix("set") {
        return decapitalized(rest)
            .into_iter()
            .chain(Some(format!("is{rest}")))
            .collect();
    }
    Vec::new()
}

/// A Kotlin property, lowered: a field of a class body, or a `val`/`var`
/// parameter of a primary constructor.
fn is_kotlin_property(node: &Syn) -> bool {
    match node.kind.as_str() {
        "field_declaration" => true,
        "formal_parameter" | "class_parameter" => {
            let written = node.text.trim_start();
            written.starts_with("val ")
                || written.starts_with("var ")
                || node
                    .children
                    .iter()
                    .any(|child| matches!(child.text.as_str(), "val" | "var"))
        }
        _ => false,
    }
}

/// The class Java sees a Kotlin file's top-level declarations in: the
/// name `@file:JvmName` gives it, else the file's name and `Kt`
/// (`Shapes.kt` is `ShapesKt`).
pub fn facade_class_name(file: &FileView) -> Option<String> {
    if !interop::has_facade_class(file.language) {
        return None;
    }
    // File annotations come before the package header.
    let header = file
        .tree
        .first("package_declaration")
        .map_or(file.text.len(), |package| {
            file.text_between(Position { line: 0, column: 0 }, package.start)
                .len()
        });
    if let Some(at) = file.text[..header].find("@file:JvmName(") {
        let named = &file.text[at + "@file:JvmName(".len()..];
        let named = named.split(')').next()?.trim().trim_matches('"');
        if !named.is_empty() {
            return Some(named.to_owned());
        }
    }
    let stem = std::path::Path::new(file.uri.path())
        .file_stem()?
        .to_str()?;
    let mut characters = stem.chars();
    let first = characters.next()?;
    Some(format!("{}{}Kt", first.to_uppercase(), characters.as_str()))
}

fn top_level_functions(file: &FileView) -> impl Iterator<Item = &Syn> {
    file.tree
        .children
        .iter()
        .filter(|node| node.kind == "method_declaration")
}

/// Whether a type is or has among its arguments one of `parameters`.
fn mentions(written: &Type, parameters: &[String]) -> bool {
    parameters.contains(&written.name)
        || written
            .arguments
            .iter()
            .any(|argument| mentions(argument, parameters))
}

/// Binds the `parameters` a written type has to what stands in their place
/// in the type given for it: `List<T>` given `List<String>` binds `T`.
fn unify(written: &Type, given: &Type, parameters: &[String], bindings: &mut Bindings) {
    if parameters.contains(&written.name) {
        if given.dimensions >= written.dimensions && !bindings.contains_key(&written.name) {
            let mut bound = given.clone();
            bound.dimensions -= written.dimensions;
            bindings.insert(written.name.clone(), bound);
        }
        return;
    }
    if written.name == given.name {
        for (written, given) in written.arguments.iter().zip(&given.arguments) {
            unify(written, given, parameters, bindings);
        }
    }
}

/// `T` of `Box<T>` bound to `String` of `Box<String>`.
fn bound(declaration: &Syn, arguments: &[Type]) -> Bindings {
    let parameters = declaration
        .child("type_parameters")
        .map(|parameters| {
            parameters
                .all("type_parameter")
                .filter_map(|parameter| parameter.first("type_identifier"))
                .map(|name| name.text.clone())
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();
    parameters
        .into_iter()
        .zip(arguments.iter().cloned())
        .collect()
}

pub fn substituted(written: Type, bindings: &Bindings) -> Type {
    if let Some(bound) = bindings.get(&written.name) {
        let mut bound = bound.clone();
        // What a bare `?` stands for is an `Object`, as far as anything
        // asked of it goes.
        if bound.name == "?" && bound.wildcard.is_none() {
            bound = Type::named("Object");
        }
        bound.dimensions += written.dimensions;
        bound.wildcard = bound.wildcard.or(written.wildcard);
        return bound;
    }
    Type {
        name: written.name,
        arguments: written
            .arguments
            .into_iter()
            .map(|argument| substituted(argument, bindings))
            .collect(),
        dimensions: written.dimensions,
        wildcard: written.wildcard,
        qualifier: written.qualifier,
    }
}

/// The type a type node writes.
pub fn type_of_node(node: &Syn) -> Type {
    match node.kind.as_str() {
        "generic_type" => {
            let name = node
                .children
                .first()
                .map(|child| last_segment(&written_name(child)).to_owned())
                .unwrap_or_default();
            let qualifier = node
                .children
                .first()
                .filter(|child| child.kind == "scoped_type_identifier")
                .and_then(|child| qualifier_of(&written_name(child)));
            let arguments = node
                .first("type_arguments")
                .map(|arguments| {
                    arguments
                        .children
                        .iter()
                        .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | ","))
                        .map(type_of_node)
                        .collect()
                })
                .unwrap_or_default();
            Type {
                name,
                arguments,
                qualifier,
                ..Type::default()
            }
        }
        "array_type" => {
            let mut element = node.child("element").map(type_of_node).unwrap_or_default();
            element.dimensions += 1;
            element
        }
        "wildcard" => {
            let bound = node
                .children
                .iter()
                .find(|child| child.kind.ends_with("type") || child.kind.ends_with("identifier"));
            match bound {
                Some(bound) => {
                    let mut written = type_of_node(bound);
                    written.wildcard =
                        Some(if node.children.iter().any(|child| child.kind == "super") {
                            "? super "
                        } else {
                            "? extends "
                        });
                    written
                }
                None => Type::named("?"),
            }
        }
        _ => {
            let text = written_name(node);
            let mut written = Type::named(last_segment(&text));
            if node.kind == "scoped_type_identifier" {
                written.qualifier = qualifier_of(&text);
            }
            written
        }
    }
}

/// A type's dotted name as written, without the annotations between its
/// segments (`Connection.@Nullable Response` is `Connection.Response`).
fn written_name(node: &Syn) -> String {
    if node.kind != "scoped_type_identifier" {
        return node.text.trim().to_owned();
    }
    node.children
        .iter()
        .filter(|child| {
            matches!(
                child.kind.as_str(),
                "type_identifier" | "scoped_type_identifier"
            )
        })
        .map(written_name)
        .collect::<Vec<_>>()
        .join(".")
}

/// `org.demo` of `org.demo.Shape`: what a dotted name is qualified with.
fn qualifier_of(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    name.rsplit_once('.')
        .map(|(qualifier, _)| qualifier.to_owned())
}

fn last_segment(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Every type below `node`, nested ones included, by name and by the
/// child indices that lead to it, in the order [`types_of`] lists them.
fn type_paths(node: &Syn, path: &mut Vec<u32>, found: &mut Vec<TypePath>) {
    if is_type_declaration(node)
        && let Some(name) = node.child("name")
    {
        found.push((name.text.clone(), path.clone()));
    }
    for (index, child) in node.children.iter().enumerate() {
        path.push(index as u32);
        type_paths(child, path, found);
        path.pop();
    }
}

/// The types `node` declares, itself included: those written, then those
/// Lombok generates (a builder class).
fn nested_types(node: &Syn) -> Vec<&Syn> {
    let written: Vec<&Syn> = node
        .walk()
        .into_iter()
        .filter(|node| is_type_declaration(node))
        .collect();
    let generated = written
        .iter()
        .filter_map(|declaration| declaration.first("class_body"))
        .flat_map(|body| body.children.iter())
        .filter(|member| member.is_generated() && is_type_declaration(member));
    let generated: Vec<&Syn> = generated.collect();
    written.into_iter().chain(generated).collect()
}

/// Every type `file` declares, nested ones included, by name.
pub fn types_of(file: &FileView) -> Vec<(&str, &Syn)> {
    file.tree
        .walk()
        .into_iter()
        .filter(|node| is_type_declaration(node))
        .filter_map(|node| Some((node.child("name")?.text.as_str(), node)))
        .collect()
}

/// An anonymous class: `new Section() { … }` declares a type of its own.
pub fn is_anonymous_class(node: &Syn) -> bool {
    node.kind == "object_creation_expression" && node.first("class_body").is_some()
}

/// The paths to the type declarations below `node` that name a supertype,
/// and to its anonymous classes.
fn extending_paths(node: &Syn, path: &mut Vec<u32>, found: &mut dyn FnMut(Vec<u32>)) {
    let names_a_supertype = is_type_declaration(node)
        && node.children.iter().any(|child| {
            matches!(
                child.kind.as_str(),
                "superclass" | "super_interfaces" | "extends_interfaces" | "interface_type_list"
            )
        });
    if names_a_supertype || is_anonymous_class(node) {
        found(path.clone());
    }
    for (index, child) in node.children.iter().enumerate() {
        path.push(index as u32);
        extending_paths(child, path, found);
        path.pop();
    }
}

/// The type nodes below `node` that no other type node holds.
fn outermost_types(node: &Syn) -> Vec<&Syn> {
    let mut found = Vec::new();
    for child in &node.children {
        if matches!(
            child.kind.as_str(),
            "type_identifier" | "generic_type" | "scoped_type_identifier"
        ) {
            found.push(child);
        } else {
            found.extend(outermost_types(child));
        }
    }
    found
}

/// A declaration a call can mean.
fn is_callable(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "annotation_type_element_declaration"
            | "function_declaration"
    )
}

pub fn is_type_declaration(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "annotation_type_declaration"
    )
}

/// One `import` of a file.
pub struct Import {
    /// The dotted name, without the `*` of an on-demand import.
    pub name: String,
    pub wildcard: bool,
    pub is_static: bool,
    /// Kotlin's `import a.B as C`: the name the file knows it by.
    pub alias: Option<String>,
}

impl Import {
    /// The name the file writes for what it imports: its alias, else the
    /// last segment of its name.
    pub(crate) fn visible_name(&self) -> &str {
        self.alias.as_deref().unwrap_or_else(|| self.last_segment())
    }

    pub(crate) fn last_segment(&self) -> &str {
        last_segment(&self.name)
    }

    /// Everything before the last segment: the package of a type import,
    /// the type of a static member import.
    pub(crate) fn qualifier(&self) -> &str {
        self.name.rsplit_once('.').map_or("", |(before, _)| before)
    }
}

pub(crate) fn imports(file: &FileView) -> Vec<Import> {
    file.tree
        .all("import_declaration")
        .map(|declaration| {
            let written = declaration.text.trim_start_matches("import").trim();
            let is_static = written.starts_with("static");
            let name = written
                .trim_start_matches("static")
                .trim()
                .trim_end_matches(';')
                .trim();
            // `com.other.Circle as Round`
            let (name, alias) = match name.split_once(" as ") {
                Some((name, alias)) => (name.trim(), Some(alias.trim().to_owned())),
                None => (name, None),
            };
            Import {
                wildcard: name.ends_with(".*"),
                name: name.trim_end_matches(".*").trim_end_matches('.').to_owned(),
                is_static,
                alias,
            }
        })
        .collect()
}

/// Whether `member` carries the `@Generated("lombok")` a delomboked
/// source writes on what Lombok made (`javax.annotation.Generated` or any
/// other `Generated`, its value given alone or as `value = …`).
pub fn is_lombok_generated(member: &Syn) -> bool {
    member.first("modifiers").is_some_and(|modifiers| {
        modifiers.children.iter().any(|annotation| {
            annotation.kind == "annotation"
                && annotation
                    .child("name")
                    .is_some_and(|name| name.text.rsplit('.').next() == Some("Generated"))
                && annotation
                    .walk()
                    .into_iter()
                    .any(|node| node.kind == "string_literal" && node.text == "\"lombok\"")
        })
    })
}

/// The members a type declaration holds, each with the identifier that
/// names it: a field declaration is one member per declarator.
pub fn members_of(declaration: &Syn) -> Vec<(&Syn, &Syn)> {
    let Some(body) = declaration.children.iter().find(|child| {
        matches!(
            child.kind.as_str(),
            "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
        )
    }) else {
        return components_of(declaration);
    };
    let mut members = components_of(declaration);
    for child in own_members(body) {
        match child.kind.as_str() {
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "enum_constant"
            | "annotation_type_element_declaration" => {
                if let Some(name) = child.child("name") {
                    members.push((child, name));
                }
            }
            "field_declaration" | "constant_declaration" => {
                for declarator in child.all("variable_declarator") {
                    if let Some(name) = declarator.child("name") {
                        members.push((child, name));
                    }
                }
            }
            _ => {}
        }
    }
    members.extend(recovered_members(body));
    members
}

/// The nodes of a type's body, not looking into the bodies it holds: a
/// nested class's, an enum constant's or an anonymous class's members, and
/// what a method declares, are not the type's.
fn own_members(body: &Syn) -> Vec<&Syn> {
    let mut found = Vec::new();
    let mut pending: Vec<&Syn> = body.children.iter().rev().collect();
    while let Some(node) = pending.pop() {
        found.push(node);
        let another_body = matches!(
            node.kind.as_str(),
            "class_body"
                | "interface_body"
                | "enum_body"
                | "annotation_type_body"
                | "block"
                | "constructor_body"
                | "lambda_expression"
        );
        if !another_body {
            pending.extend(node.children.iter().rev());
        }
    }
    found
}

/// [`members_of`] as paths from `declaration`, so a snapshot can keep them.
fn member_paths(declaration: &Syn) -> Vec<MemberPath> {
    let mut paths: HashMap<usize, Vec<u32>> = HashMap::new();
    let mut pending = vec![(declaration, Vec::new())];
    while let Some((node, path)) = pending.pop() {
        for (index, child) in node.children.iter().enumerate() {
            let mut below = path.clone();
            below.push(index as u32);
            pending.push((child, below));
        }
        paths.insert(std::ptr::from_ref(node) as usize, path);
    }
    let path_of = |node: &Syn| paths.get(&(std::ptr::from_ref(node) as usize)).cloned();
    members_of(declaration)
        .into_iter()
        .filter_map(|(member, name)| Some((name.text.clone(), path_of(member)?, path_of(name)?)))
        .collect()
}

/// The child indices that lead from `root` to `target`, a node of its tree:
/// only the children spanning `target` are entered, and a class body
/// holding members Lombok generates, which sit at their annotation,
/// outside the body.
fn indices_to(root: &Syn, target: &Syn) -> Option<Vec<u32>> {
    if std::ptr::eq(root, target) {
        return Some(Vec::new());
    }
    root.children.iter().enumerate().find_map(|(index, child)| {
        let spans = child.start <= target.start && target.end <= child.end;
        let holds_generated =
            || child.kind == "class_body" && child.children.iter().any(Syn::is_generated);
        if !spans && !holds_generated() {
            return None;
        }
        let mut path = indices_to(child, target)?;
        path.insert(0, index as u32);
        Some(path)
    })
}

/// The node the child indices `path` lead to from `root`.
fn at_path<'a>(root: &'a Syn, path: &[u32]) -> Option<&'a Syn> {
    path.iter()
        .try_fold(root, |node, index| node.children.get(*index as usize))
}

/// A member the parser could not finish: where a call is still being
/// typed, the declaration below it ends up inside an error — a parameter
/// list with the method's name somewhere in front of it.
fn recovered_members(body: &Syn) -> Vec<(&Syn, &Syn)> {
    let nodes = body.walk();
    // Where each finished declaration's parameters start, looked up once
    // per parameter list: a large class has thousands of nodes.
    let owned: std::collections::BTreeSet<Position> = nodes
        .iter()
        .filter(|node| {
            // A lambda's or a record's parameters are not a method's.
            matches!(
                node.kind.as_str(),
                "method_declaration"
                    | "constructor_declaration"
                    | "lambda_expression"
                    | "record_declaration"
            )
        })
        .filter_map(|node| node.child("parameters"))
        .map(|own| own.start)
        .collect();
    let orphaned = nodes
        .iter()
        .filter(|node| node.kind == "formal_parameters")
        .filter(|parameters| !owned.contains(&parameters.start));
    orphaned
        .filter_map(|parameters| {
            let name = nodes
                .iter()
                .filter(|node| is_identifier(node) && node.end <= parameters.start)
                .max_by_key(|node| node.end)?;
            Some((*parameters, *name))
        })
        .collect()
}

/// The components a record declares: each is a field and an accessor.
pub fn components_of(declaration: &Syn) -> Vec<(&Syn, &Syn)> {
    declaration
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|child| child.kind == "formal_parameter")
                .filter_map(|component| Some((component, component.child("name")?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The parameters a method or constructor declares.
/// For each parameter of a Kotlin function, whether it has a default value:
/// the `=` after it.
fn defaulted_parameters(declaration: &Syn) -> Vec<bool> {
    let Some(parameters) = declaration.child("parameters") else {
        return Vec::new();
    };
    let mut defaulted: Vec<bool> = Vec::new();
    for child in &parameters.children {
        match child.kind.as_str() {
            "formal_parameter" | "spread_parameter" => defaulted.push(false),
            "=" => {
                if let Some(last) = defaulted.last_mut() {
                    *last = true;
                }
            }
            _ => {}
        }
    }
    defaulted
}

pub fn parameters_of(declaration: &Syn) -> Vec<&Syn> {
    if declaration.kind == "formal_parameters" {
        return declaration
            .children
            .iter()
            .filter(|child| matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter"))
            .collect();
    }
    declaration
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|child| {
                    matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What `node` declares in its own right: a local, a parameter, a pattern
/// variable, a loop variable, a caught exception, a resource.
fn locals_of(node: &Syn) -> Vec<(&Syn, &Syn)> {
    let mut declarations = Vec::new();
    match node.kind.as_str() {
        "method_declaration" | "constructor_declaration" | "lambda_expression" => {
            for parameter in parameters_of(node) {
                // `String... names`: the name is its declarator's.
                let name = parameter.child("name").or_else(|| {
                    parameter
                        .children
                        .iter()
                        .find(|child| child.kind == "variable_declarator")
                        .and_then(|declarator| declarator.child("name"))
                });
                if let Some(name) = name {
                    declarations.push((parameter, name));
                }
            }
            // A lambda's untyped parameters: `x -> …` or `(a, b) -> …`. Only
            // the names themselves: an identifier deeper in a parameter list
            // is an annotation's or a type's name, not a declaration.
            match node.child("parameters") {
                Some(name) if name.kind == "identifier" => declarations.push((node, name)),
                Some(inferred) if inferred.kind == "inferred_parameters" => {
                    for name in &inferred.children {
                        if name.kind == "identifier" {
                            declarations.push((node, name));
                        }
                    }
                }
                _ => {}
            }
            if node.child("parameters").is_none()
                && let Some(name) = node
                    .children
                    .iter()
                    .find(|child| child.kind == "identifier")
            {
                declarations.push((node, name));
            }
        }
        "enhanced_for_statement" => {
            if let Some(name) = node.child("name") {
                declarations.push((node, name));
            }
        }
        // `{ x, y -> … }` of Kotlin.
        "lambda_literal" => {
            for parameter in node
                .first("lambda_parameters")
                .into_iter()
                .flat_map(|list| list.all("variable_declaration"))
            {
                if let Some(name) = parameter.first("identifier") {
                    declarations.push((parameter, name));
                }
            }
        }
        // A local of one `case` is in scope in the cases after it.
        "switch_block" => {
            for group in node
                .children
                .iter()
                .filter(|child| child.kind == "switch_block_statement_group")
            {
                for statement in group
                    .children
                    .iter()
                    .filter(|child| child.kind == "local_variable_declaration")
                {
                    for declarator in statement.all("variable_declarator") {
                        if let Some(name) = declarator.child("name") {
                            declarations.push((statement, name));
                        }
                    }
                }
            }
        }
        "catch_clause" => {
            for parameter in node.walk() {
                if parameter.kind == "catch_formal_parameter"
                    && let Some(name) = parameter.child("name")
                {
                    declarations.push((parameter, name));
                }
            }
        }
        _ => {}
    }
    for child in &node.children {
        match child.kind.as_str() {
            "local_variable_declaration" => {
                for declarator in child.all("variable_declarator") {
                    if let Some(name) = declarator.child("name") {
                        declarations.push((child, name));
                    }
                }
            }
            // A pattern's variable is declared by `instanceof` or a `case`:
            // a statement that writes neither is not walked.
            "expression_statement"
            | "if_statement"
            | "while_statement"
            | "for_statement"
            | "return_statement"
                if child.text.contains("instanceof") || child.text.contains("case") =>
            {
                for pattern in child.walk() {
                    match pattern.kind.as_str() {
                        "type_pattern" => {
                            let name = pattern.child("name").or_else(|| pattern.children.last());
                            declarations.extend(name.map(|name| (pattern, name)));
                        }
                        "instanceof_expression" => {
                            let name = pattern.child("name");
                            declarations.extend(name.map(|name| (pattern, name)));
                        }
                        "record_pattern_component" => {
                            let name = pattern
                                .children
                                .last()
                                .filter(|name| name.kind == "identifier");
                            declarations.extend(name.map(|name| (pattern, name)));
                        }
                        _ => {}
                    }
                }
            }
            "resource_specification" => {
                for resource in child.walk() {
                    if resource.kind == "resource"
                        && let Some(name) = resource.child("name")
                    {
                        declarations.push((resource, name));
                    }
                }
            }
            _ => {}
        }
    }
    declarations
}

/// The name of the type whose body `at` is in, innermost first, and its
/// declaration.
pub fn enclosing_type(tree: &Syn, at: Position) -> Option<(String, &Syn)> {
    let path = path_to(tree, at);
    path.into_iter()
        .rev()
        .find(|node| is_type_declaration(node))
        .and_then(|node| Some((node.child("name")?.text.clone(), node)))
}

/// Every node covering `at`, outermost first.
pub fn path_to(tree: &Syn, at: Position) -> Vec<&Syn> {
    let mut path = vec![tree];
    let mut current = tree;
    while let Some(child) = next_child(current, at) {
        path.push(child);
        current = child;
    }
    path
}

/// The child to follow towards `at`: the one that holds it outright, and
/// only failing that the one that ends there — a position at the start of
/// a name is in the name, not in the `.` in front of it.
fn next_child(node: &Syn, at: Position) -> Option<&Syn> {
    let written = || node.children.iter().filter(|child| !child.is_generated());
    written()
        .find(|child| child.start <= at && at < child.end)
        .or_else(|| written().find(|child| child.covers(at)))
}

/// The first expression among a node's children.
fn first_expression(node: &Syn) -> Option<&Syn> {
    node.children
        .iter()
        .find(|child| !matches!(child.kind.as_str(), "(" | ")" | ";"))
}

/// What the name at the cursor means: its declaration, wherever it is.
impl Snapshot {
    /// Where a go-to-definition at `at` goes: the declaration the name
    /// means, or for a Kotlin type written by its import alias
    /// (`Round` of `import a.Circle as Round`), the alias itself.
    pub fn definition_at(&self, uri: &Url, at: Position) -> Option<Found<'_>> {
        self.alias_at(uri, at)
            .or_else(|| self.declaration_at(uri, at))
    }

    fn alias_at(&self, uri: &Url, at: Position) -> Option<Found<'_>> {
        let file = self.file(uri)?;
        if !features(file.language).has_import_aliases() {
            return None;
        }
        let name = identifier_at(&file.tree, at)?;
        let path = path_to(&file.tree, name.start);
        if path.iter().any(|node| node.kind == "import_declaration") {
            return None;
        }
        // A member selected through a receiver is not the type.
        let parent = parent_of(&path, name)?;
        let selected = match parent.kind.as_str() {
            "method_invocation" => {
                parent
                    .child("name")
                    .is_some_and(|child| child.start == name.start)
                    && parent.child("object").is_some()
            }
            "field_access" => parent
                .child("field")
                .is_some_and(|child| child.start == name.start),
            _ => false,
        };
        if selected {
            return None;
        }
        let (import, alias) = file.tree.all("import_declaration").find_map(|import| {
            let alias = import
                .children
                .iter()
                .skip_while(|child| child.kind != "as")
                .find(|child| child.kind == "identifier")?;
            (alias.text == name.text).then_some((import, alias))
        })?;
        // A local or a member of that name hides the alias.
        let means = self.name_in_scope(&name.text, file, name.start)?;
        is_type_declaration(means.node).then_some(Found {
            file,
            node: import,
            name: alias,
            bindings: Bindings::new(),
        })
    }

    pub fn declaration_at(&self, uri: &Url, at: Position) -> Option<Found<'_>> {
        let file = self.file(uri)?;
        // `break`, `continue` and a `{@link}` are not identifiers.
        let at_the_cursor = path_to(&file.tree, at);
        if let Some(found) = self.label_at(&at_the_cursor, file) {
            return Some(found);
        }
        if let Some(found) = self.javadoc_reference_at(&at_the_cursor, file, at) {
            return Some(found);
        }
        if let Some(found) = self.chained_at(&at_the_cursor, file) {
            return Some(found);
        }
        if let Some(found) = self.superclass_at(&at_the_cursor, file) {
            return Some(found);
        }
        let name = identifier_at(&file.tree, at)?;
        if let Some(declared) = self.declares(file, name) {
            return Some(declared);
        }
        let path = path_to(&file.tree, name.start);
        // `com.demo.shapes.Circle` names one type, not four.
        let dotted = path
            .iter()
            .rev()
            .find(|node| node.kind == "scoped_type_identifier");
        if let Some(dotted) = dotted {
            let ends_there = dotted
                .children
                .last()
                .is_some_and(|last| last.start == name.start);
            if ends_there {
                // `new Document.OutputSettings()` calls a constructor.
                let creation = path.iter().rev().find(|node| {
                    node.kind == "object_creation_expression"
                        && node.child("type").is_some_and(|created| {
                            created.start == dotted.start && created.end == dotted.end
                        })
                });
                if let Some(creation) = creation {
                    return self.created(creation, file);
                }
                return self.type_named(&dotted.text, file);
            }
        }
        let parent = parent_of(&path, name);
        self.meaning_of(name, parent, file)
    }

    /// Whether the identifier is the name of a declaration: then it means
    /// that declaration, whatever else carries the same name.
    fn declares<'a>(&'a self, file: &'a FileView, name: &'a Syn) -> Option<Found<'a>> {
        let path = path_to(&file.tree, name.start);
        let declaration = path.iter().rev().find(|node| {
            declared_name(node).is_some_and(|declared| declared.start == name.start)
        })?;
        Some(Found {
            file,
            node: declaration,
            name,
            bindings: Bindings::new(),
        })
    }

    /// The cursor on the `this` or `super` of `this(…)` or `super(…)`: the
    /// constructor it calls, as jdtls answers.
    fn chained_at<'a>(&'a self, path: &[&'a Syn], file: &'a FileView) -> Option<Found<'a>> {
        let [.., invocation, keyword] = path else {
            return None;
        };
        if invocation.kind != "explicit_constructor_invocation"
            || !matches!(keyword.kind.as_str(), "this" | "super")
            || invocation.child("constructor")?.start != keyword.start
        {
            return None;
        }
        self.chained(invocation, file)
    }

    /// The cursor on `super`: the class it stands for.
    fn superclass_at<'a>(&'a self, path: &[&'a Syn], file: &'a FileView) -> Option<Found<'a>> {
        let at = path.last()?.start;
        let on_super = path
            .iter()
            .flat_map(|node| node.children.iter())
            .any(|child| child.kind == "super" && (child.covers(at) || child.end == at));
        if !on_super {
            return None;
        }
        let class = path.iter().rev().find(|node| is_type_declaration(node))?;
        let of = Found {
            file,
            node: class,
            name: class.child("name")?,
            bindings: Bindings::new(),
        };
        self.supertypes(&of).into_iter().next()
    }

    /// The `break` or `continue` at `at` in `uri`, if the cursor is on one.
    pub fn jump_at(&self, uri: &Url, at: Position) -> Option<&Syn> {
        let file = self.file(uri)?;
        path_to(&file.tree, at)
            .into_iter()
            .rev()
            .find(|node| matches!(node.kind.as_str(), "break_statement" | "continue_statement"))
    }

    /// `break`/`continue`, with a label or without: the loop they leave.
    fn label_at<'a>(&'a self, path: &[&'a Syn], file: &'a FileView) -> Option<Found<'a>> {
        let jump = path
            .iter()
            .rev()
            .find(|node| matches!(node.kind.as_str(), "break_statement" | "continue_statement"))?;
        let label = jump.children.iter().find(|child| is_identifier(child));
        let loop_or_label = match label {
            Some(label) => path.iter().find(|node| {
                node.kind == "labeled_statement"
                    && node
                        .children
                        .first()
                        .is_some_and(|named| named.text == label.text)
            })?,
            None => path.iter().rev().find(|node| is_loop_or_switch(node))?,
        };
        Some(Found {
            file,
            node: loop_or_label,
            name: loop_or_label.children.first()?,
            bindings: Bindings::new(),
        })
    }

    /// `{@link #area()}` in a javadoc comment: the member it names.
    fn javadoc_reference_at<'a>(
        &'a self,
        path: &[&'a Syn],
        file: &'a FileView,
        at: Position,
    ) -> Option<Found<'a>> {
        let comment = path
            .iter()
            .rev()
            .find(|node| node.kind == "block_comment")?;
        let line = comment
            .text
            .lines()
            .nth((at.line - comment.start.line) as usize)?;
        let linked = line.split_once("{@link")?.1;
        let name: String = linked
            .trim()
            .trim_start_matches('#')
            .chars()
            .take_while(|character| character.is_alphanumeric() || *character == '_')
            .collect();
        let of = self.enclosing(file, comment.start)?;
        self.member(&of, &name, None)
    }

    /// The declaration the identifier `name` refers to, read from what it
    /// sits in: a call's name is a method of its receiver, a field access
    /// is a member of its object, anything else is resolved by scope.
    fn meaning_of<'a>(
        &'a self,
        name: &Syn,
        parent: Option<&'a Syn>,
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let parent = parent?;
        let names_it = |field: &str| {
            parent
                .child(field)
                .is_some_and(|child| child.start == name.start)
        };
        match parent.kind.as_str() {
            "method_invocation" if names_it("name") => self.invoked(parent, file).or_else(|| {
                // `action()` of a parameter or a local of a function type
                // (`invoke`) names that variable.
                if !features(file.language).invokes_function_typed_values()
                    || parent.child("object").is_some()
                {
                    return None;
                }
                self.name_in_scope(&name.text, file, name.start)
            }),
            "field_access" if names_it("field") => {
                let object = parent.child("object")?;
                let receiver = self.type_of_expression(object, file);
                let member = receiver
                    .as_ref()
                    .and_then(|receiver| self.members_holder(receiver, file, object.start))
                    .and_then(|owner| {
                        self.member(&owner, &name.text, None)
                            .filter(|member| !is_private_java_field(member, file))
                            .or_else(|| self.java_getter(&owner, &name.text, file))
                    })
                    .or_else(|| self.extension_property(receiver.as_ref()?, &name.text, file));
                // `org.demo.Shape.ORIGIN`: a type named in full.
                member
                    .or_else(|| self.dotted_type(parent, file))
                    .or_else(|| {
                        let means = self.name_in_scope(&name.text, file, name.start)?;
                        // After a dot Kotlin never means a local or a
                        // parameter of that name, only a type.
                        (features(file.language).name_after_dot_may_be_local()
                            || is_type_declaration(means.node))
                        .then_some(means)
                    })
            }
            // `import static org.demo.Shape.Kind.ROUND;`: the types on the
            // way are named in full.
            "scoped_identifier" if names_it("name") => self
                .dotted_type(parent, file)
                .or_else(|| self.name_in_scope(&name.text, file, name.start)),
            "object_creation_expression" => self.created(parent, file),
            "method_reference" => {
                let receiver = parent.children.first()?;
                let owner = if receiver.start == name.start {
                    return self.name_in_scope(&name.text, file, name.start);
                } else if is_identifier(receiver) {
                    self.type_named(&receiver.text, file).or_else(|| {
                        let written = self.type_of_expression(receiver, file)?;
                        self.of_type(&written, file)
                    })?
                } else {
                    let written = self.type_of_expression(receiver, file)?;
                    self.of_type(&written, file)?
                };
                self.member(&owner, &name.text, None)
            }
            // `printer.print(copies = 2)`: the parameter of the call.
            "named_argument" if names_it("key") => {
                let path = path_to(&file.tree, name.start);
                let call = path
                    .iter()
                    .rev()
                    .find(|node| node.kind == "method_invocation")?;
                let callee = self.invoked(call, file)?;
                parameters_of(callee.node)
                    .into_iter()
                    .find_map(|parameter| {
                        let named = parameter.child("name")?;
                        (named.text == name.text).then_some(Found {
                            file: callee.file,
                            node: parameter,
                            name: named,
                            bindings: Bindings::new(),
                        })
                    })
            }
            "element_value_pair" if names_it("key") => {
                let path = path_to(&file.tree, name.start);
                let annotation = path.iter().rev().find(|node| {
                    matches!(node.kind.as_str(), "annotation" | "marker_annotation")
                })?;
                let declaration = self.type_named(&annotation.child("name")?.text, file)?;
                self.member(&declaration, &name.text, None)
            }
            "switch_label" => {
                let switch = self.switch_of(file, name.start)?;
                self.member(&switch, &name.text, None)
            }
            _ => self.name_in_scope(&name.text, file, name.start),
        }
    }

    /// The type a dotted name of identifiers names in full
    /// (`org.demo.Outer.Inner`), if it names one.
    fn dotted_type<'a>(&'a self, dotted: &Syn, file: &'a FileView) -> Option<Found<'a>> {
        let written: String = dotted
            .text
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        let is_dotted = written.contains('.')
            && written.split('.').all(|part| {
                !part.is_empty()
                    && part.chars().all(|character| {
                        character.is_alphanumeric() || matches!(character, '_' | '$')
                    })
            });
        if !is_dotted {
            return None;
        }
        self.type_named(&written, file)
    }

    /// The type a `switch` switches on: a `case` label names its members.
    pub(crate) fn switch_of<'a>(&'a self, file: &'a FileView, at: Position) -> Option<Found<'a>> {
        let path = path_to(&file.tree, at);
        let switch = path
            .iter()
            .rev()
            .find(|node| node.kind == "switch_expression")?;
        let condition = switch.child("condition")?;
        let inner = condition
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "(" | ")"))?;
        let written = self.type_of_expression(inner, file)?;
        self.of_type(&written, file)
    }
}

/// Whether two methods' erased parameter types agree, a type variable
/// (`?`) agreeing with any type.
fn same_erasure(left: &[String], right: &[String]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| left == right || left == "?" || right == "?")
}

/// What a `break` or `continue` with no label leaves.
fn is_loop_or_switch(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "while_statement"
            | "for_statement"
            | "enhanced_for_statement"
            | "do_statement"
            | "switch_expression"
    )
}

/// What Kotlin knows a variable to be where the cursor is, after an `is`
/// test: in the branch `if (shape is Circle) …` or `when (shape) { is
/// Circle -> … }` runs, and to the right of `shape is Circle && …`.
fn smart_cast(variable: &Syn, from: &FileView) -> Option<Type> {
    let at = variable.start;
    let path = path_to(&from.tree, at);
    for (index, node) in path.iter().enumerate().rev() {
        let inside = |part: &Syn| part.start <= at && at < part.end;
        match node.kind.as_str() {
            "if_expression" => {
                let condition = node.child("condition")?;
                let in_consequence = condition.end <= at
                    && !node
                        .children
                        .iter()
                        .any(|child| child.kind == "else" && child.start <= at);
                if in_consequence && let Some(written) = narrowed_by(condition, &variable.text) {
                    return Some(type_of_node(written));
                }
            }
            "binary_expression"
                if node
                    .child("operator")
                    .is_some_and(|operator| operator.text == "&&") =>
            {
                let (left, right) = (node.child("left")?, node.child("right")?);
                if inside(right)
                    && let Some(written) = narrowed_by(left, &variable.text)
                {
                    return Some(type_of_node(written));
                }
            }
            "when_entry" => {
                let arrow = node.children.iter().find(|child| child.kind == "->")?;
                let entry = node.child("condition")?;
                if at < arrow.end {
                    continue;
                }
                let when = path.get(index.checked_sub(1)?)?;
                let subject = when.first("when_subject").and_then(|subject| {
                    subject
                        .children
                        .iter()
                        .find(|child| child.kind == "identifier")
                });
                let written = match subject {
                    Some(subject) if subject.text == variable.text && entry.kind == "type_test" => {
                        entry
                            .children
                            .iter()
                            .find(|child| !matches!(child.kind.as_str(), "is" | "!is"))
                            .filter(|_| entry.children.iter().any(|child| child.kind == "is"))
                    }
                    None => narrowed_by(entry, &variable.text),
                    _ => None,
                };
                if let Some(written) = written {
                    return Some(type_of_node(written));
                }
            }
            _ => {}
        }
    }
    None
}

/// The type `condition` tests `variable` for with `is`, where it holds in
/// whatever the condition guards: `a is B`, or one of the `&&` operands.
fn narrowed_by<'a>(condition: &'a Syn, variable: &str) -> Option<&'a Syn> {
    match condition.kind.as_str() {
        "is_expression" => {
            let left = condition.child("left")?;
            let positive = condition.children.iter().any(|child| child.kind == "is");
            (positive && left.kind == "identifier" && left.text == variable)
                .then(|| condition.child("right"))
                .flatten()
        }
        "parenthesized_expression" => condition
            .children
            .iter()
            .find_map(|inner| narrowed_by(inner, variable)),
        "binary_expression"
            if condition
                .child("operator")
                .is_some_and(|operator| operator.text == "&&") =>
        {
            narrowed_by(condition.child("left")?, variable)
                .or_else(|| narrowed_by(condition.child("right")?, variable))
        }
        _ => None,
    }
}

/// The identifier `at` is in, or the one that ends there.
fn identifier_at(tree: &Syn, at: Position) -> Option<&Syn> {
    first_identifier(tree, at, &|node| node.start <= at && at < node.end)
        .or_else(|| first_identifier(tree, at, &|node| node.end == at))
}

/// The first identifier, in tree order, that `accepts`: only the nodes
/// covering `at` are entered, where every identifier asked for lies.
fn first_identifier<'a>(
    node: &'a Syn,
    at: Position,
    accepts: &dyn Fn(&Syn) -> bool,
) -> Option<&'a Syn> {
    if is_identifier(node) && accepts(node) {
        return Some(node);
    }
    node.children
        .iter()
        .filter(|child| child.covers(at))
        .find_map(|child| first_identifier(child, at, accepts))
}

/// The identifier a declaration names, where it names one. A field or a
/// local declares one name per declarator, so it is not one of these.
fn declared_name(node: &Syn) -> Option<&Syn> {
    let names_itself = matches!(
        node.kind.as_str(),
        "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "annotation_type_declaration"
            | "annotation_type_element_declaration"
            | "enum_constant"
            | "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "variable_declarator"
            | "formal_parameter"
            | "catch_formal_parameter"
            | "resource"
            | "type_pattern"
            | "enhanced_for_statement"
    );
    if names_itself {
        return node.child("name");
    }
    if node.kind == "type_parameter" {
        return node.first("type_identifier");
    }
    if node.kind == "record_pattern_component" {
        return node
            .children
            .last()
            .filter(|name| name.kind == "identifier");
    }
    if node.kind == "spread_parameter" {
        return node
            .all("variable_declarator")
            .next()
            .and_then(|declarator| declarator.child("name"));
    }
    None
}

pub fn is_identifier(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "identifier" | "type_identifier" | "field_identifier"
    )
}

/// `text` on one line, every run of whitespace a single space.
fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The node whose child `name` is, in a path that ends at it.
fn parent_of<'a>(path: &[&'a Syn], name: &Syn) -> Option<&'a Syn> {
    let at = path
        .iter()
        .rposition(|node| node.start == name.start && node.kind == name.kind)?;
    path.get(at.checked_sub(1)?).copied()
}

/// What hover shows of the name at a place.
pub struct HoverText<'a> {
    pub found: Found<'a>,
    pub signature: String,
    /// The declaration's javadoc as markdown, if it has one.
    pub documentation: Option<String>,
}

impl Snapshot {
    /// The declaration of the name at `at`, its signature as jdtls shows
    /// it there and its documentation.
    pub fn hover_at(&self, uri: &Url, at: Position) -> Option<HoverText<'_>> {
        self.hover_at_with(uri, at, &|_| None)
    }

    /// [`Self::hover_at`], `java_level` giving the Java level of the project
    /// a file is in. JDT parses a Javadoc comment at the level of the
    /// project of the element it documents: the declaring file's for a
    /// workspace one, the asking file's for a library's (its class file is
    /// on that project's class path). An unknown level is the latest.
    pub fn hover_at_with(
        &self,
        uri: &Url,
        at: Position,
        java_level: &dyn Fn(&Url) -> Option<u32>,
    ) -> Option<HoverText<'_>> {
        let found = self.declaration_at(uri, at)?;
        // A type of the workspace in a `java` package (one only the JDK may
        // declare) is none JDT's search finds, and jdtls shows nothing.
        if features(found.file.language).reserves_java_packages_for_jdk()
            && !found.file.library
            && is_type_declaration(found.node)
            && self
                .package(found.file)
                .is_some_and(|package| package == "java" || package.starts_with("java."))
        {
            return None;
        }
        // Where a generic Java method is called, jdtls shows it with its
        // type parameters as the call binds them.
        let arguments = self
            .file(uri)
            .and_then(|file| self.type_arguments_of_call(&found, file, at));
        let mut signature = match &arguments {
            Some(arguments) => self.method_signature(&found, Some(arguments)),
            None => self.signature_of(&found)?,
        };
        // jdtls names a Java type with its package and the types it is in,
        // and where it is used, with the type arguments written there.
        if features(found.file.language).qualifies_hover_names() && is_type_declaration(found.node)
        {
            let name = self.qualified_type_name(found.file, found.node);
            let arguments = self
                .file(uri)
                .and_then(|file| type_arguments_at_use(file, at, &found));
            signature = match arguments {
                Some(arguments) => format!("{name}{arguments}"),
                None => format!("{name}{}", &signature[found.name.text.len()..]),
            };
        }
        // Asked only of a comment with a snippet: it reads the build file.
        let snippet_tags = || {
            java_level(if found.file.library {
                uri
            } else {
                &found.file.uri
            })
            .is_none_or(|level| level >= SNIPPET_LEVEL)
        };
        // JDT cannot parse a sealed type below Java 17: its Javadoc is lost.
        let level_of = || {
            java_level(if found.file.library {
                uri
            } else {
                &found.file.uri
            })
        };
        let documentation = if features(found.file.language).parses_sealed_types_by_level()
            && is_type_declaration(found.node)
            && is_sealed(found.node)
            && level_of().is_some_and(|level| level < SEALED_LEVEL)
        {
            None
        } else {
            self.javadoc_with(&found, &snippet_tags)
        };
        Some(HoverText {
            found,
            signature,
            documentation,
        })
    }
}

impl Snapshot {
    /// What the call of a generic Java method at `at` binds each of the
    /// method's type parameters to: the type arguments written in the call
    /// (`Collections.<String>emptyList()`), else what its arguments give
    /// (`singletonList(name)` binds `T` to `String`), a primitive boxed.
    /// `None` at the declaration, for a method with no type parameters of
    /// its own, and where the arguments leave one unbound or bind it to a
    /// wildcard: there the declaration's own form stands.
    fn type_arguments_of_call(
        &self,
        method: &Found<'_>,
        file: &FileView,
        at: Position,
    ) -> Option<Bindings> {
        if !features(method.file.language).binds_type_parameters_in_hover()
            || !features(file.language).binds_type_parameters_in_hover()
            || method.node.kind != "method_declaration"
        {
            return None;
        }
        let introduced = type_parameter_names(method.node);
        if introduced.is_empty() {
            return None;
        }
        let name = identifier_at(&file.tree, at)?;
        let path = path_to(&file.tree, name.start);
        let call = path
            .iter()
            .rev()
            .find(|node| node.kind == "method_invocation")
            .filter(|call| {
                call.child("name")
                    .is_some_and(|named| named.start == name.start && named.end == name.end)
            })?;
        let bindings = match call.child("type_arguments") {
            Some(written) => {
                let arguments: Vec<Type> = written
                    .children
                    .iter()
                    .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | "," | "comment"))
                    .map(type_of_node)
                    .collect();
                if arguments.len() != introduced.len() {
                    return None;
                }
                introduced.iter().cloned().zip(arguments).collect()
            }
            None => self.bound_by_arguments(method, call, file)?,
        };
        introduced
            .iter()
            .map(|parameter| {
                let bound = bindings.get(parameter)?;
                if bound.wildcard.is_some()
                    || bound.name == "?"
                    || mentions(bound, &["?".to_owned()])
                {
                    return None;
                }
                let boxed = (bound.dimensions == 0)
                    .then(|| typerules::boxed(&bound.name))
                    .flatten()
                    .map(Type::named);
                Some((parameter.clone(), boxed.unwrap_or_else(|| bound.clone())))
            })
            .collect()
    }

    /// A Java declaration's Javadoc as Markdown, as jdtls's hover shows it.
    /// A method with none of its own (or only a `///` comment, which jdtls
    /// does not read) shows what the method it overrides says.
    pub fn javadoc_of(&self, found: &Found<'_>) -> Option<String> {
        self.javadoc_with(found, &|| true)
    }

    /// [`Self::javadoc_of`], `snippet_tags` saying whether the level the
    /// comment is read at knows `{@snippet}` ([`SNIPPET_LEVEL`]).
    fn javadoc_with(&self, found: &Found<'_>, snippet_tags: &dyn Fn() -> bool) -> Option<String> {
        // jdtls shows a type parameter the Javadoc of what declares it.
        if features(found.file.language).documents_type_parameters_by_owner()
            && found.node.kind == "type_parameter"
        {
            let owner = path_to(&found.file.tree, found.node.start)
                .into_iter()
                .rev()
                .find(|node| is_type_declaration(node) || node.kind == "method_declaration")?;
            let name = owner.child("name")?;
            return self.javadoc_with(
                &Found {
                    file: found.file,
                    node: owner,
                    name,
                    bindings: found.bindings.clone(),
                },
                snippet_tags,
            );
        }
        let is_method = features(found.file.language).inherits_method_documentation()
            && found.node.kind == "method_declaration";
        // What the method overrides: jdtls says so under the description.
        let nearest = if is_method {
            self.overridden_nearest(found)
        } else {
            Vec::new()
        };
        let relation = (!nearest.is_empty()).then(|| {
            nearest
                .iter()
                .map(overriding_line)
                .collect::<Vec<_>>()
                .join(", ")
        });
        // What Lombok documents a member with, jdtls's hover does not
        // show: it reads the source, where the member is not.
        if let Some(comment) = self
            .javadoc_comment(found)
            .filter(|_| !found.node.is_generated())
        {
            // `{@throws X {@inheritDoc}}` says what the method it overrides says.
            let inherited = is_method
                .then(|| {
                    crate::feature::javadoc::with_inherited_tags(comment, &|tag, name| {
                        self.inherited_tag(found, tag, name)
                    })
                })
                .flatten();
            let comment = inherited.as_deref().unwrap_or(comment);
            let type_parameters = if is_method {
                type_parameter_names(found.node)
            } else {
                Vec::new()
            };
            // A type parameter it says nothing of is what the method it
            // overrides says of it.
            let with_type_parameters = is_method
                .then(|| {
                    crate::feature::javadoc::with_inherited_type_parameters(
                        comment,
                        &type_parameters,
                        &|name| self.inherited_tag(found, "param", name),
                    )
                })
                .flatten();
            let comment = with_type_parameters.as_deref().unwrap_or(comment);
            // What the signature declares jdtls lists too, whatever the
            // comment says of it.
            let (names, thrown): (Vec<String>, Vec<String>) = if is_method {
                (
                    parameters(found.node, &Bindings::new())
                        .into_iter()
                        .map(|parameter| parameter.name)
                        .collect(),
                    found
                        .node
                        .first("throws")
                        .map(|throws| {
                            throws
                                .children
                                .iter()
                                .filter(|child| child.kind != "throws" && child.kind != ",")
                                .map(|child| child.text.clone())
                                .collect()
                        })
                        .unwrap_or_default(),
                )
            } else {
                (Vec::new(), Vec::new())
            };
            let markdown = crate::feature::javadoc::javadoc_markdown_of_method(
                comment,
                &Linker {
                    snapshot: self,
                    from: found,
                },
                relation.as_deref(),
                &type_parameters,
                &names,
                &thrown,
                !comment.contains("{@snippet") || snippet_tags(),
            );
            return Some(markdown).filter(|markdown| !markdown.is_empty());
        }
        if !is_method {
            return None;
        }
        // A method with no Javadoc of its own (or only a `///` comment,
        // which jdtls does not read) shows what the method it overrides
        // says: its description and what it says of the parameters.
        let overridden = self.documenting_overridden(found)?;
        let comment = self.javadoc_comment(&overridden)?;
        let linker = Linker {
            snapshot: self,
            from: &overridden,
        };
        let overridden_names: Vec<String> = parameters(overridden.node, &Bindings::new())
            .into_iter()
            .map(|parameter| parameter.name)
            .collect();
        // jdtls names the parameters as this method does, and lists what it
        // declares to throw.
        let own_names: Vec<String> = parameters(found.node, &Bindings::new())
            .into_iter()
            .map(|parameter| parameter.name)
            .collect();
        let names: Vec<(String, String)> = if own_names.len() == overridden_names.len() {
            own_names.into_iter().zip(overridden_names).collect()
        } else {
            overridden_names
                .into_iter()
                .map(|name| (name.clone(), name))
                .collect()
        };
        let thrown: Vec<String> = found
            .node
            .first("throws")
            .map(|throws| {
                throws
                    .children
                    .iter()
                    .filter(|child| child.kind != "throws" && child.kind != ",")
                    .map(|child| child.text.clone())
                    .collect()
            })
            .unwrap_or_default();
        let returns = overridden
            .node
            .child("type")
            .is_some_and(|written| written.text != "void");
        let markdown = crate::feature::javadoc::javadoc_inherited(
            comment,
            &linker,
            relation.as_deref(),
            &names,
            &thrown,
            returns,
        );
        Some(markdown).filter(|markdown| !markdown.is_empty())
    }

    /// What the `tag` of `name` says in the nearest method `found`
    /// overrides that says something of it, up its supertypes.
    fn inherited_tag(&self, found: &Found<'_>, tag: &str, name: &str) -> Option<String> {
        let mut current = self.documenting_overridden(found)?;
        for _ in 0..8 {
            if let Some(text) = self
                .javadoc_comment(&current)
                .and_then(|comment| crate::feature::javadoc::tag_text(comment, tag, name))
                .filter(|text| text != "{@inheritDoc}" && !text.is_empty())
            {
                return Some(text);
            }
            current = self.documenting_overridden(&current)?;
        }
        None
    }

    /// What jdtls says a method overrides: the nearest interface method it
    /// implements, then the nearest class method it overrides, `Object`'s
    /// among them.
    fn overridden_nearest<'a>(&'a self, method: &Found<'a>) -> Vec<Found<'a>> {
        if method.node.kind != "method_declaration" {
            return Vec::new();
        }
        let specified = self.overridden_in(method, Some(true));
        let overridden = self
            .overridden_in(method, Some(false))
            .or_else(|| self.object_method_overridden(method));
        specified.into_iter().chain(overridden).collect()
    }

    /// A Java declaration's Javadoc as a completion item shows it.
    /// A method with none of its own shows what the method it overrides
    /// says, as the hover does.
    pub fn javadoc_summary_of(&self, found: &Found<'_>) -> Option<String> {
        if let Some(comment) = self.javadoc_comment(found) {
            // jdtls reads a completion item's documentation within 750 ms
            // (`CompletionResolveHandler`, `SimpleTimeLimiter.callWithTimeout`)
            // and sends none for what it cannot convert in that time:
            // `java.util.Formatter`'s 89,000-character Javadoc, three times
            // the next largest one the JDK's types have.
            if comment.len() > JDTLS_DOCUMENTATION_LIMIT {
                return None;
            }
            // `{@inheritDoc}` in its description is the description of the
            // method it overrides.
            let inherited = self.description_inherited(found, comment);
            let comment = inherited.as_deref().unwrap_or(comment);
            let markdown = crate::feature::javadoc::javadoc_summary(
                comment,
                &Linker {
                    snapshot: self,
                    from: found,
                },
                self.snippet_tags(comment),
            );
            return Some(markdown).filter(|markdown| !markdown.is_empty());
        }
        if !features(found.file.language).inherits_method_documentation()
            || found.node.kind != "method_declaration"
        {
            return None;
        }
        let overridden = self
            .documented_overridden(found)
            .or_else(|| self.documenting_overridden(found))?;
        let comment = self.javadoc_comment(&overridden)?;
        let markdown = crate::feature::javadoc::javadoc_summary(
            comment,
            &Linker {
                snapshot: self,
                from: &overridden,
            },
            self.snippet_tags(comment),
        );
        Some(markdown).filter(|markdown| !markdown.is_empty())
    }

    /// Whether a Java method has a parameter whose type is written with an
    /// enclosing type as qualifier (`Document.OutputSettings`, or an array
    /// of it). jdtls gives such a method no documentation in a completion
    /// list; this mirrors that. A nested type written by simple name, as a
    /// type argument, or behind a package (`java.lang.String`) is not
    /// affected, nor is a qualified return type, nor a JDK or library method
    /// (jdtls reads those docs from attached sources:
    /// `String.resolveConstantDesc(MethodHandles.Lookup)` keeps its own).
    pub fn has_member_type_qualified_parameter(&self, method: &Found<'_>) -> bool {
        if method.file.library
            || !features(method.file.language).hides_docs_of_member_qualified_parameters()
            || method.node.kind != "method_declaration"
        {
            return false;
        }
        parameters_of(method.node).into_iter().any(|parameter| {
            if parameter.kind != "formal_parameter" {
                return false;
            }
            let Some(mut written) = parameter.child("type") else {
                return false;
            };
            if written.kind == "array_type" {
                match written.child("element") {
                    Some(element) => written = element,
                    None => return false,
                }
            }
            written.kind == "scoped_type_identifier"
                && written.children.len() >= 2
                && self
                    .type_named(&written.children[0].text, method.file)
                    .is_some()
        })
    }

    /// Whether `comment` is read at a Java level that knows `{@snippet}`:
    /// the level of the project completion is asked from, which reads the
    /// build file only for a comment with a snippet.
    fn snippet_tags(&self, comment: &str) -> bool {
        !comment.contains("{@snippet")
            || self
                .project
                .as_ref()
                .and_then(LinkProject::compiler_level)
                .is_none_or(|level| level >= SNIPPET_LEVEL)
    }

    /// `comment` with the `{@inheritDoc}` of its description, or its missing
    /// description, replaced by the description of the nearest method
    /// `found` overrides that has one.
    fn description_inherited(&self, found: &Found<'_>, comment: &str) -> Option<String> {
        // `{@inheritDoc}`, or `{@inheritDoc CharSequence}` naming the type.
        const INHERIT: &str = "{@inheritDoc";
        if found.node.kind != "method_declaration" {
            return None;
        }
        let own = description_of(comment);
        let missing = own.is_empty();
        if !missing && !own.contains(INHERIT) {
            return None;
        }
        let overridden = self.documented_overridden(found)?;
        let description = description_of(self.javadoc_comment(&overridden)?).replace('\n', "\n * ");
        if missing {
            // Only block tags (`@throws X {@inheritDoc}`): the description goes
            // above them.
            let (opening, rest) = comment.split_once('\n')?;
            return (opening.trim() == "/**")
                .then(|| format!("{opening}\n * {description}\n{rest}"));
        }
        let start = comment.find(INHERIT)?;
        let end = start + comment[start..].find('}')? + 1;
        Some(format!(
            "{}{description}{}",
            &comment[..start],
            &comment[end..]
        ))
    }

    /// The method whose description a method's completion item takes where
    /// it has none of its own, or `{@inheritDoc}`: the nearest one up its
    /// supertypes that says something, what it specifies (an interface's)
    /// before what it overrides, as jdtls reads it.
    fn documented_overridden<'a>(&'a self, method: &Found<'a>) -> Option<Found<'a>> {
        let mut level = self.overridden_nearest(method);
        for _ in 0..8 {
            if let Some(found) = level.iter().find(|candidate| {
                self.javadoc_comment(candidate).is_some_and(|comment| {
                    let description = description_of(comment);
                    !description.is_empty() && !description.contains("{@inheritDoc")
                })
            }) {
                return Some(found.clone());
            }
            level = level
                .iter()
                .flat_map(|above| self.overridden_nearest(above))
                .collect();
            if level.is_empty() {
                break;
            }
        }
        None
    }

    fn javadoc_comment<'a>(&self, found: &Found<'a>) -> Option<&'a str> {
        if !features(found.file.language).has_javadoc() {
            return None;
        }
        // A field's comment is above its declaration, not its declarator.
        let declaration = if found.node.kind == "variable_declarator" {
            path_to(&found.file.tree, found.node.start)
                .into_iter()
                .rev()
                .find(|node| {
                    matches!(
                        node.kind.as_str(),
                        "field_declaration" | "constant_declaration"
                    )
                })
                .unwrap_or(found.node)
        } else {
            found.node
        };
        // A member Lombok generates carries the Javadoc it gives it.
        if declaration.is_generated() {
            return declaration
                .first("block_comment")
                .filter(|comment| comment.text.starts_with("/**"))
                .map(|comment| comment.text.as_str());
        }
        self.comment_above(found.file, declaration)
            .filter(|comment| comment.text.starts_with("/**"))
            .map(|comment| comment.text.as_str())
    }
}

/// A Javadoc comment's description: what comes before its first block tag,
/// one line each, without the comment's own markup.
fn description_of(comment: &str) -> String {
    let body = |line: &str| {
        line.trim_start()
            .trim_start_matches('*')
            .trim_start()
            .to_owned()
    };
    let lines: Vec<String> = comment
        .lines()
        .map(|line| {
            line.trim_start()
                .trim_start_matches("/**")
                .trim_end()
                .trim_end_matches("*/")
        })
        .map(body)
        .take_while(|line| !line.starts_with('@'))
        .skip_while(String::is_empty)
        .collect();
    lines.join("\n").trim().to_owned()
}

/// How jdtls says a method overrides another under its description:
/// `**Overrides:** toString() in Object`, or `**Specified by:**` where the
/// other is an interface's. The parameters are `...`.
fn overriding_line(overridden: &Found<'_>) -> String {
    let path = path_to(&overridden.file.tree, overridden.name.start);
    let owner = path.iter().rev().find(|node| is_type_declaration(node));
    let owner_name = owner
        .and_then(|owner| owner.child("name"))
        .map(|name| name.text.as_str())
        .unwrap_or_default();
    let label = match owner.map(|owner| owner.kind.as_str()) {
        Some("interface_declaration" | "annotation_type_declaration") => "Specified by",
        _ => "Overrides",
    };
    let takes = if parameters_of(overridden.node).is_empty() {
        ""
    } else {
        "..."
    };
    format!(
        "**{label}:** {}({takes}) in {owner_name}",
        overridden.name.text
    )
}

/// What a declaration's Javadoc names, looked up from the declaration.
struct Linker<'a, 'b> {
    snapshot: &'a Snapshot,
    from: &'b Found<'b>,
}

impl Linker<'_, '_> {
    /// The declaration `target` (`#area()`, `Shape#area`, `String`) names.
    fn named(&self, target: &str) -> Option<Found<'_>> {
        self.named_in(target).map(|(_, found)| found)
    }

    /// Like `named`, with the type the target is written against (`Set` in
    /// `Set#stream`), which is not the declaring one for an inherited member.
    fn named_in(&self, target: &str) -> Option<(Found<'_>, Found<'_>)> {
        let (type_name, member) = target.split_once('#').unwrap_or((target, ""));
        let owner = if type_name.is_empty() {
            if is_type_declaration(self.from.node) {
                self.snapshot.declared(self.from.file, self.from.node)?
            } else {
                self.snapshot
                    .enclosing(self.from.file, self.from.node.start)?
            }
        } else {
            self.snapshot.type_named(type_name, self.from.file)?
        };
        if member.is_empty() {
            return Some((owner.clone(), owner));
        }
        let name = member.split('(').next().unwrap_or(member).trim();
        let Some((_, written)) = member.split_once('(') else {
            let found = self.snapshot.member(&owner, name, None)?;
            return Some((owner, found));
        };
        // `padding(int, int)` is a method, the one taking these types.
        let arguments: Vec<String> = written
            .trim_end_matches(')')
            .split(',')
            .map(|argument| {
                let argument = argument.split('<').next().unwrap_or_default().trim();
                let dimensions = argument.matches("[]").count();
                let raw = argument
                    .trim_end_matches("[]")
                    .trim_end_matches("...")
                    .trim();
                let spread = if argument.ends_with("...") { "..." } else { "" };
                format!(
                    "{}{}{spread}",
                    raw.rsplit('.').next().unwrap_or(raw),
                    "[]".repeat(dimensions)
                )
            })
            .filter(|argument| !argument.is_empty())
            .collect();
        let mut candidates = Vec::new();
        self.snapshot
            .members_named(&owner, name, &mut candidates, &mut 0);
        candidates.retain(|candidate| is_callable(candidate.node));
        let by_types = candidates
            .iter()
            .position(|candidate| self.snapshot.erased_parameter_types(candidate) == arguments);
        let by_count = || {
            candidates
                .iter()
                .position(|candidate| parameters_of(candidate.node).len() == arguments.len())
        };
        let chosen = by_types.or_else(by_count).unwrap_or(0);
        (!candidates.is_empty()).then(|| (owner, candidates.swap_remove(chosen)))
    }

    /// What a link to a library declaration goes to: the type named in the
    /// link when the member is inherited (`Set#stream` is `Set`'s file, not
    /// `Collection`'s), as jdtls does. A member written without a type
    /// (`#getCause()`) is the declaring type's, inherited or not.
    fn linked(&self, target: &str) -> Option<Found<'_>> {
        let (owner, found) = self.named_in(target)?;
        let written = !target.split('#').next().unwrap_or_default().is_empty();
        Some(
            if written && found.file.library && found.file.uri != owner.file.uri {
                owner
            } else {
                found
            },
        )
    }
}

impl crate::feature::javadoc::Resolve for Linker<'_, '_> {
    fn link(&self, target: &str) -> Option<String> {
        let Some(found) = self.linked(target) else {
            // The JDK's javadoc names only what the JDK has, all of which a
            // full JDK holds even where these sources leave it out.
            return self.in_the_jdk(target);
        };
        // A declaration of a library has no line to go to: jdtls names the
        // file.
        Some(if found.file.library {
            found.file.uri.to_string()
        } else {
            format!("{}#{}", found.file.uri, found.name.start.line + 1)
        })
    }

    fn link_length(&self, target: &str) -> Option<usize> {
        let project = self.snapshot.project.as_ref()?;
        let found = self.linked(target)?;
        if !found.file.library {
            return None;
        }
        let module = crate::feature::inlay::jdk_module(&found.file.uri)?;
        let libraries = self.snapshot.libraries()?;
        let home = libraries.jdk_home()?;
        let version = libraries.jdk_version()?;
        let major: u32 = version.split('.').next()?.parse().ok()?;
        let package = self.snapshot.package(found.file)?;
        let source_file = found.file.uri.path_segments()?.next_back()?.to_owned();
        // The class file of the type declaring it, `Outer$Inner.class` for
        // a nested type; none for a local or anonymous class.
        let mut names: Vec<&str> = Vec::new();
        let mut in_code = false;
        for node in path_to(&found.file.tree, found.name.start) {
            if is_anonymous_class(node) || (is_type_declaration(node) && in_code) {
                return None;
            }
            if is_type_declaration(node) {
                names.push(&node.child("name")?.text);
            }
            in_code |= node.kind == "block";
        }
        if names.is_empty() {
            return None;
        }
        let link = crate::feature::javadoc::jdtls_jdk_link(
            &project.name,
            project.maven,
            home.to_str()?,
            major,
            &module,
            &package,
            &source_file,
            &format!("{}.class", names.join("$")),
            found.name.start.line + 1,
        )?;
        Some(link.chars().count())
    }

    fn doc_root(&self) -> Option<String> {
        crate::feature::inlay::jdk_module(&self.from.file.uri)?;
        let version = self.snapshot.libraries()?.jdk_version()?;
        let mut parts = version.split('.');
        let major = match parts.next()? {
            // Java 8 and before are 1.8.
            "1" => parts.next()?,
            major => major,
        };
        Some(format!(
            "https://docs.oracle.com/en/java/javase/{major}/docs/api"
        ))
    }

    fn value(&self, target: &str) -> Option<(String, String)> {
        let found = self.named(target)?;
        let declarator = found.node.all("variable_declarator").find(|declarator| {
            declarator
                .child("name")
                .is_some_and(|named| named.text == found.name.text)
        })?;
        let value = declarator.child("value")?;
        let at = if found.file.library {
            found.file.uri.to_string()
        } else {
            format!("{}#{}", found.file.uri, found.name.start.line + 1)
        };
        Some((value.text.clone(), at))
    }
}

/// The types of `java.lang`, which every file sees without an import, sorted.
const JAVA_LANG: &[&str] = &[
    "AbstractMethodError",
    "AbstractStringBuilder",
    "Appendable",
    "ApplicationShutdownHooks",
    "ArithmeticException",
    "ArrayIndexOutOfBoundsException",
    "ArrayStoreException",
    "AssertionError",
    "AssertionStatusDirectives",
    "AutoCloseable",
    "Boolean",
    "BootstrapMethodError",
    "Byte",
    "Character",
    "CharacterData",
    "CharacterData00",
    "CharacterData01",
    "CharacterData02",
    "CharacterData03",
    "CharacterData0E",
    "CharacterDataLatin1",
    "CharacterDataPrivateUse",
    "CharacterDataUndefined",
    "CharacterName",
    "CharSequence",
    "Class",
    "ClassCastException",
    "ClassCircularityError",
    "ClassFormatError",
    "ClassLoader",
    "ClassNotFoundException",
    "ClassValue",
    "Cloneable",
    "CloneNotSupportedException",
    "Comparable",
    "Compiler",
    "ConditionalSpecialCasing",
    "Deprecated",
    "Double",
    "Enum",
    "EnumConstantNotPresentException",
    "Error",
    "Exception",
    "ExceptionInInitializerError",
    "FdLibm",
    "Float",
    "FunctionalInterface",
    "IllegalAccessError",
    "IllegalAccessException",
    "IllegalArgumentException",
    "IllegalCallerException",
    "IllegalMonitorStateException",
    "IllegalStateException",
    "IllegalThreadStateException",
    "IncompatibleClassChangeError",
    "IndexOutOfBoundsException",
    "InheritableThreadLocal",
    "InstantiationError",
    "InstantiationException",
    "Integer",
    "InternalError",
    "InterruptedException",
    "Iterable",
    "LayerInstantiationException",
    "LinkageError",
    "LiveStackFrame",
    "LiveStackFrameInfo",
    "Long",
    "Math",
    "Module",
    "ModuleLayer",
    "NamedPackage",
    "NegativeArraySizeException",
    "NoClassDefFoundError",
    "NoSuchFieldError",
    "NoSuchFieldException",
    "NoSuchMethodError",
    "NoSuchMethodException",
    "NullPointerException",
    "Number",
    "NumberFormatException",
    "Object",
    "OutOfMemoryError",
    "Override",
    "Package",
    "Process",
    "ProcessBuilder",
    "ProcessEnvironment",
    "ProcessHandle",
    "ProcessHandleImpl",
    "ProcessImpl",
    "PublicMethods",
    "Readable",
    "Record",
    "ReflectiveOperationException",
    "Runnable",
    "Runtime",
    "RuntimeException",
    "RuntimePermission",
    "SafeVarargs",
    "SecurityException",
    "SecurityManager",
    "Short",
    "Shutdown",
    "StackFrameInfo",
    "StackOverflowError",
    "StackStreamFactory",
    "StackTraceElement",
    "StackWalker",
    "StrictMath",
    "String",
    "StringBuffer",
    "StringBuilder",
    "StringCoding",
    "StringConcatHelper",
    "StringIndexOutOfBoundsException",
    "StringLatin1",
    "StringUTF16",
    "SuppressWarnings",
    "System",
    "Terminator",
    "Thread",
    "ThreadDeath",
    "ThreadGroup",
    "ThreadLocal",
    "Throwable",
    "TypeNotPresentException",
    "UnknownError",
    "UnsatisfiedLinkError",
    "UnsupportedClassVersionError",
    "UnsupportedOperationException",
    "VerifyError",
    "VersionProps",
    "VirtualMachineError",
    "Void",
    "WeakPairMap",
];

impl Linker<'_, '_> {
    /// Where the JDK type `target` names is, for a comment of the JDK: in
    /// the package it is written with (`java.net.URL`), imported from, or
    /// else the comment's own, in the module of the comment's file.
    fn in_the_jdk(&self, target: &str) -> Option<String> {
        let file = self.from.file;
        if !file.library
            || target.trim_start_matches('#').is_empty()
            || target.starts_with('<')
            || target.starts_with('"')
        {
            return None;
        }
        crate::feature::inlay::jdk_module(&file.uri)?;
        let named = target.split('#').next().unwrap_or_default();
        let named = named
            .split(['(', '<', '['])
            .next()
            .unwrap_or_default()
            .trim();
        // The same file: `#area()`.
        if named.is_empty() {
            return Some(file.uri.to_string());
        }
        let mut parts = named.split('.');
        let mut package: Vec<&str> = Vec::new();
        let mut type_name = None;
        for part in parts.by_ref() {
            if part.starts_with(|character: char| character.is_ascii_uppercase()) {
                type_name = Some(part);
                break;
            }
            package.push(part);
        }
        let type_name = type_name?;
        let package = if package.is_empty() {
            let imported = file.text.lines().find_map(|line| {
                let name = line
                    .trim()
                    .strip_prefix("import ")?
                    .strip_suffix(';')?
                    .trim();
                name.strip_suffix(&format!(".{type_name}"))
                    .map(str::to_owned)
            });
            // Neither written nor imported: the comment's own package when
            // it holds the type, else `java.lang`, which every file sees.
            // A name neither written nor imported is `java.lang`'s where
            // that has it, else the comment's own package.
            let own = self.snapshot.package(file);
            imported
                .or_else(|| {
                    JAVA_LANG
                        .binary_search(&type_name)
                        .is_ok()
                        .then(|| "java.lang".to_owned())
                })
                .or(own)
                .or_else(|| Some("java.lang".to_owned()))?
        } else {
            package.join(".")
        };
        let mut uri = file.uri.clone();
        let mut path: Vec<String> = Vec::new();
        for segment in file.uri.path_segments()? {
            path.push(segment.to_owned());
            if crate::feature::inlay::jdk_module(&file.uri).as_deref() == Some(segment) {
                break;
            }
        }
        path.extend(package.split('.').map(str::to_owned));
        path.push(format!("{type_name}.java"));
        uri.set_path(&path.join("/"));
        Some(uri.to_string())
    }
}

impl Snapshot {
    /// The package a segment of an import's name names, dotted up to that
    /// segment, where the package is there: jdtls shows a package by its
    /// name (`javax` in `import javax.xml.bind.Binder`), and nothing for
    /// one the project does not have.
    pub fn package_at(&self, uri: &Url, at: Position) -> Option<String> {
        let file = self.file(uri)?;
        let name = identifier_at(&file.tree, at)?;
        let path = path_to(&file.tree, name.start);
        let import = path
            .iter()
            .position(|node| node.kind == "import_declaration")?;
        let dotted = path[import..]
            .iter()
            .find(|node| node.kind == "scoped_identifier" || node.kind == "identifier")?;
        let prefix = file.text_between(dotted.start, name.end);
        let package: String = prefix
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        // The last segment of a single-type import is the type.
        if name.end == dotted.end && path[import].first("asterisk").is_none() {
            return None;
        }
        self.package_exists(&package).then_some(package)
    }

    /// Whether the project's dependencies are still being resolved: what no
    /// library has is then not what there is none of.
    pub fn libraries_resolving(&self) -> bool {
        self.libraries
            .as_ref()
            .is_some_and(|libraries| libraries.is_resolving())
    }

    /// Whether a file of the workspace or of a library is in `package` or
    /// below it.
    pub fn package_exists(&self, package: &str) -> bool {
        self.workspace_has_package(package)
            || self
                .libraries
                .as_ref()
                .is_some_and(|libraries| libraries.has_package(package))
    }

    /// Whether a file of the workspace is in `package` or below it.
    pub fn workspace_has_package(&self, package: &str) -> bool {
        let below = format!("{package}.");
        self.files.iter().any(|candidate| {
            !candidate.library
                && package_of(self, candidate)
                    .is_some_and(|declared| declared == package || declared.starts_with(&below))
        })
    }
}

/// The most characters of Javadoc jdtls turns into a completion item's
/// documentation before its 750 ms limit gives up on it.
const JDTLS_DOCUMENTATION_LIMIT: usize = 65_536;

/// The Java level from which JDT's Javadoc parser reads `{@snippet}` as a
/// tag; below it the snippet is text.
pub const SNIPPET_LEVEL: u32 = 18;

/// The Java level that has sealed types.
const SEALED_LEVEL: u32 = 17;

/// Whether a type declaration has the `sealed` modifier.
fn is_sealed(declaration: &Syn) -> bool {
    declaration.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .text
            .split_whitespace()
            .any(|word| word == "sealed")
    })
}

/// How a generic type is shown where it is used rather than declared: with
/// the arguments written there (`java.util.Map<String, String>`), or none
/// where it is used raw. `None` where the declaration's own form stands: at
/// the declaration, and where the name is not a type (`Outer.make()`).
fn type_arguments_at_use(file: &FileView, at: Position, found: &Found<'_>) -> Option<String> {
    let name = identifier_at(&file.tree, at)?;
    if file.uri == found.file.uri && name.start == found.name.start {
        return None;
    }
    if name.kind != "type_identifier" {
        return None;
    }
    let path = path_to(&file.tree, name.start);
    let mut at_name = path
        .iter()
        .rposition(|node| node.start == name.start && node.kind == name.kind)?;
    // `Outer.Inner<T>`: the arguments belong to the whole dotted name.
    while at_name > 0 && path[at_name - 1].kind == "scoped_type_identifier" {
        if path[at_name - 1]
            .children
            .last()
            .is_none_or(|last| last.start != path[at_name].start)
        {
            return None;
        }
        at_name -= 1;
    }
    let parent = at_name.checked_sub(1).map(|index| path[index]);
    match parent {
        Some(generic) if generic.kind == "generic_type" => {
            let arguments = generic
                .child("type_arguments")
                .or_else(|| generic.first("type_arguments"))?;
            // jdtls names each argument by its simple name (`AttributeRange`
            // of `Range.AttributeRange`); a diamond has none to name.
            let named: Vec<String> = arguments
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | "," | "comment"))
                .map(|child| type_of_node(child).written())
                .collect();
            if named.is_empty() {
                return Some(type_arguments_text(&arguments.text));
            }
            Some(format!("<{}>", named.join(", ")))
        }
        _ => Some(String::new()),
    }
}

/// `<String,List<String>>` as jdtls prints it: `<String, List<String>>`.
fn type_arguments_text(written: &str) -> String {
    let collapsed = collapse_whitespace(written);
    let mut text = String::new();
    for piece in collapsed.split(',') {
        if !text.is_empty() {
            text.push_str(", ");
        }
        text.push_str(piece.trim());
    }
    text.replace("< ", "<").replace(" >", ">")
}

/// How a declaration reads on hover, as jdtls words it.
impl Snapshot {
    pub fn signature_of(&self, found: &Found<'_>) -> Option<String> {
        let node = found.node;
        match node.kind.as_str() {
            "method_declaration" | "annotation_type_element_declaration" => {
                Some(self.method_signature(found, None))
            }
            "constructor_declaration" | "compact_constructor_declaration" => {
                let language = features(found.file.language);
                let parameters: Vec<String> = parameters(node, &Bindings::new())
                    .iter()
                    .map(|parameter| {
                        format!("{}{}", parameter.annotations, language.parameter(parameter))
                    })
                    .collect();
                // jdtls names a constructor after its class, qualified:
                // `com.demo.Point.Point(int x)`.
                let owner = self
                    .java_owner(found)
                    .map(|owner| format!("{owner}."))
                    .unwrap_or_default();
                // jdtls lists what a constructor throws, as for a method.
                let thrown = node
                    .first("throws")
                    .filter(|_| features(found.file.language).lists_constructor_exceptions())
                    .map(|throws| {
                        format!(
                            " {}",
                            throws.text.split_whitespace().collect::<Vec<_>>().join(" ")
                        )
                    })
                    .unwrap_or_default();
                Some(format!(
                    "{owner}{}({}){thrown}",
                    found.name.text,
                    parameters.join(", ")
                ))
            }
            "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "annotation_type_declaration" => {
                let parameters = type_parameters_of(node);
                let written = if parameters.is_empty() {
                    String::new()
                } else {
                    format!("<{}>", parameters.join(", "))
                };
                Some(format!("{}{written}", found.name.text))
            }
            "enum_constant" => Some(found.name.text.clone()),
            // jdtls shows a type parameter with its bounds: `T extends Node`.
            "type_parameter" => Some(
                if features(found.file.language).shows_type_parameter_bounds() {
                    collapse_whitespace(&node.text)
                } else {
                    found.name.text.clone()
                },
            ),
            "field_declaration" | "constant_declaration" => self.field_signature(found, node),
            // A field's own name: the declaration it is a declarator of.
            "variable_declarator"
                if let Some(field) = path_to(&found.file.tree, node.start)
                    .into_iter()
                    .rev()
                    .find(|around| {
                        around
                            .children
                            .iter()
                            .any(|child| std::ptr::eq(child, node))
                    })
                    .filter(|around| {
                        matches!(
                            around.kind.as_str(),
                            "field_declaration" | "constant_declaration"
                        )
                    }) =>
            {
                let field = Found {
                    file: found.file,
                    node: field,
                    name: found.name,
                    bindings: found.bindings.clone(),
                };
                self.field_signature(&field, field.node)
            }
            // A local or a parameter is shown with the method it is in.
            _ => {
                let written = self.type_of_declaration(found)?.written();
                let owner = self.owning_method(found)?;
                Some(format!("{written} {} - {owner}", found.name.text))
            }
        }
    }

    /// A field as jdtls shows it: its type and name, and the value of a
    /// constant.
    fn field_signature(&self, found: &Found<'_>, node: &Syn) -> Option<String> {
        let written = self.type_of_declaration(found)?.written();
        let value = assigned_value(node, &found.name.text);
        let is_constant = is_compile_time_constant(node, &found.name.text, &written);
        match value.filter(|_| is_constant) {
            Some(value) => Some(format!(
                "{written} {} = {}",
                found.name.text,
                match found.file.library {
                    true => decimal_integer(value, &written)
                        .unwrap_or_else(|| decoded_unicode_escapes(value)),
                    false => decoded_unicode_escapes(value),
                }
            )),
            None => Some(format!("{written} {}", found.name.text)),
        }
    }

    /// `arguments`: what a call binds the method's own type parameters
    /// to, shown in their place as jdtls does where the method is called:
    /// `<String> List<String> java.util.Collections.singletonList(String o)`.
    fn method_signature(&self, found: &Found<'_>, arguments: Option<&Bindings>) -> String {
        let node = found.node;
        // jdtls qualifies a Java method with the type that declares it:
        // `int com.demo.Main.sum(int a, int b)`.
        let name = match self.java_owner(found) {
            Some(owner) => format!("{owner}.{}", found.name.text),
            None => found.name.text.clone(),
        };
        // Called on a `Map<String, String>`, a method is shown with `String`
        // for `K`: and with `Object` for what a `?` stands for.
        let bindings: Bindings = found
            .bindings
            .iter()
            .map(|(name, bound)| {
                let any = bound.name == "?" && bound.wildcard.is_none();
                (
                    name.clone(),
                    if any {
                        Type::named("Object")
                    } else {
                        bound.clone()
                    },
                )
            })
            .collect();
        let (bindings, type_parameters) = match arguments {
            Some(arguments) => {
                let mut bindings = bindings;
                bindings.extend(
                    arguments
                        .iter()
                        .map(|(name, bound)| (name.clone(), bound.clone())),
                );
                let written = type_parameter_names(node)
                    .iter()
                    .filter_map(|name| arguments.get(name))
                    .map(Type::written)
                    .collect();
                (bindings, written)
            }
            None => (bindings, type_parameters_of(node)),
        };
        let shape = MethodShape {
            name,
            type_parameters,
            returns: node
                .child("type")
                .map(|written| substituted(type_of_node(written), &bindings).written()),
            parameters: parameters(node, &bindings),
            thrown: node
                .first("throws")
                .map(|throws| throws.text.split_whitespace().collect::<Vec<_>>().join(" ")),
        };
        features(found.file.language).method_signature(&shape)
    }

    /// The type declaring a Java member, qualified (`com.demo.Outer.Inner`);
    /// `None` for Kotlin, whose hover does not qualify.
    fn java_owner(&self, found: &Found<'_>) -> Option<String> {
        if !features(found.file.language).qualifies_hover_names() {
            return None;
        }
        let owner = path_to(&found.file.tree, found.node.start)
            .into_iter()
            .rev()
            .filter(|node| node.start != found.node.start || node.kind != found.node.kind)
            .find(|node| is_type_declaration(node))?;
        Some(self.qualified_type_name(found.file, owner))
    }

    /// A type declaration's name with its package and the types it is
    /// nested in: `com.demo.Outer.Inner`.
    pub fn qualified_type_name(&self, file: &FileView, declaration: &Syn) -> String {
        // A type Lombok generates starts where the class holding it does.
        let enclosing: Vec<&Syn> = if declaration.is_generated() {
            indices_to(&file.tree, declaration)
                .map(|path| {
                    let mut node: &Syn = &file.tree;
                    let mut above = Vec::new();
                    for index in path {
                        above.push(node);
                        node = &node.children[index as usize];
                    }
                    above
                })
                .unwrap_or_default()
        } else {
            path_to(&file.tree, declaration.start)
                .into_iter()
                .filter(|node| node.start < declaration.start)
                .collect()
        };
        let mut names: Vec<String> = enclosing
            .into_iter()
            .filter(|node| is_type_declaration(node))
            .filter_map(|node| node.child("name").map(|name| name.text.clone()))
            .collect();
        if let Some(name) = declaration.child("name") {
            names.push(name.text.clone());
        }
        if let Some(package) = self.package(file) {
            names.insert(0, package);
        }
        names.join(".")
    }

    /// `com.demo.Main.sum(int, int)`: the method a local belongs to.
    fn owning_method(&self, found: &Found<'_>) -> Option<String> {
        let path = path_to(&found.file.tree, found.name.start);
        let method = path.iter().rev().find(|node| {
            matches!(
                node.kind.as_str(),
                "method_declaration" | "constructor_declaration"
            )
        })?;
        let (owner, declaration) = enclosing_type(&found.file.tree, method.start)?;
        // Java names every type it is nested in; Kotlin only the innermost.
        let (package, owner) = if features(found.file.language).qualifies_hover_names() {
            (
                String::new(),
                self.qualified_type_name(found.file, declaration),
            )
        } else {
            (
                self.package(found.file)
                    .map(|package| format!("{package}."))
                    .unwrap_or_default(),
                owner,
            )
        };
        let types: Vec<String> = parameters_of(method)
            .iter()
            .map(|parameter| {
                let written = parameter
                    .child("type")
                    .map(type_of_node)
                    .unwrap_or_default();
                written.written()
            })
            .collect();
        Some(format!(
            "{package}{owner}.{}({})",
            method.child("name")?.text,
            types.join(", ")
        ))
    }
}

/// The parameters a declaration takes, each with its type as written
/// (the type parameters in `bindings` filled in) and its name. A record
/// takes its components.
pub fn parameters(declaration: &Syn, bindings: &Bindings) -> Vec<Parameter> {
    let source = if declaration.kind == "record_declaration" {
        components_of(declaration)
            .into_iter()
            .map(|(component, _)| component)
            .collect::<Vec<_>>()
    } else {
        parameters_of(declaration)
    };
    source
        .iter()
        .map(|parameter| {
            // A spread parameter writes its type by position, not under a
            // `type` field.
            let written = parameter
                .child("type")
                .or_else(|| parameter.children.first())
                .map(type_of_node)
                .unwrap_or_default();
            let name = declared_name(parameter)
                .or_else(|| parameter.child("name"))
                .map(|name| name.text.clone())
                .unwrap_or_default();
            let annotations = parameter
                .first("modifiers")
                .map(|modifiers| {
                    modifiers
                        .children
                        .iter()
                        .filter(|modifier| modifier.kind.ends_with("annotation"))
                        .map(|annotation| format!("{} ", collapse_whitespace(&annotation.text)))
                        .collect()
                })
                .unwrap_or_default();
            Parameter {
                written: substituted(written, bindings).written(),
                name,
                spread: parameter.kind == "spread_parameter",
                annotations,
            }
        })
        .collect()
}

/// The erasure of the first bound of `declaration`'s type parameter
/// `name`: `Builder` of `B extends Builder<C, B>`; `None` for one
/// without a bound.
fn erased_bound(declaration: &Syn, name: &str) -> Option<Type> {
    let parameter = declaration
        .child("type_parameters")?
        .all("type_parameter")
        .find(|parameter| {
            parameter
                .first("type_identifier")
                .is_some_and(|named| named.text == name)
        })?;
    let bound = parameter.first("type_bound")?;
    let first = bound
        .children
        .iter()
        .find(|child| child.kind != "extends" && child.kind != "&")?;
    let mut erased = type_of_node(first);
    erased.arguments.clear();
    Some(erased)
}

/// The names of the type parameters a declaration introduces.
pub(crate) fn type_parameter_names(declaration: &Syn) -> Vec<String> {
    declaration
        .child("type_parameters")
        .map(|parameters| {
            parameters
                .all("type_parameter")
                .filter_map(|parameter| parameter.first("type_identifier"))
                .map(|name| name.text.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn type_parameters_of(declaration: &Syn) -> Vec<String> {
    declaration
        .child("type_parameters")
        .map(|parameters| {
            parameters
                .all("type_parameter")
                .map(written_type_parameter)
                .collect()
        })
        .unwrap_or_default()
}

/// A type parameter as jdtls shows it: its bounds by their simple names
/// (`T extends Node` of `T extends org.jsoup.nodes.Node`). A parameter whose
/// bounds name nothing by a dotted name stays as written.
fn written_type_parameter(parameter: &Syn) -> String {
    let as_written = || parameter.text.clone();
    if !parameter.text.contains('.') {
        return as_written();
    }
    let (Some(name), Some(bound)) = (
        parameter
            .children
            .iter()
            .find(|child| matches!(child.kind.as_str(), "identifier" | "type_identifier")),
        parameter.first("type_bound"),
    ) else {
        return as_written();
    };
    let bounds: Vec<String> = bound
        .children
        .iter()
        .filter(|child| !matches!(child.kind.as_str(), "extends" | "&" | "comment"))
        .map(|child| type_of_node(child).written())
        .collect();
    if bounds.is_empty() {
        return as_written();
    }
    format!("{} extends {}", name.text, bounds.join(" & "))
}

/// Whether a field is a constant whose value jdtls shows on hover: final
/// (an interface's fields are), of a primitive type or `String`, and set to
/// an expression of literals and names — no call, no `new`.
fn is_compile_time_constant(declaration: &Syn, name: &str, written: &str) -> bool {
    let is_final = declaration.kind == "constant_declaration"
        || declaration.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .children
                .iter()
                .any(|modifier| modifier.kind == "final")
        });
    let constant_type = matches!(
        written,
        "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "String"
    );
    let Some(value) = declaration
        .all("variable_declarator")
        .find(|declarator| {
            declarator
                .child("name")
                .is_some_and(|named| named.text == name)
        })
        .and_then(|declarator| declarator.child("value"))
    else {
        return false;
    };
    let computed = value.walk().into_iter().any(|node| {
        matches!(
            node.kind.as_str(),
            "method_invocation"
                | "object_creation_expression"
                | "array_creation_expression"
                | "array_initializer"
                | "lambda_expression"
                | "method_reference"
                | "assignment_expression"
                | "update_expression"
                | "instanceof_expression"
                | "switch_expression"
        )
    });
    is_final && constant_type && !computed
}

/// An integer constant of a library as its class file gives it, in decimal:
/// jdtls reads a library's constant from the compiled field, so `0x00000100`
/// is `256`. `None` for anything but one integer literal of `int`, `long`,
/// `short` or `byte`.
fn decimal_integer(value: &str, written: &str) -> Option<String> {
    let bits = match written {
        "int" => 32,
        "long" => 64,
        "short" => 16,
        "byte" => 8,
        _ => return None,
    };
    let value = value.trim();
    let (negative, digits) = match value.strip_prefix('-') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, value),
    };
    let digits = digits.trim_end_matches(['l', 'L']).replace('_', "");
    let lower = digits.to_ascii_lowercase();
    let magnitude = if let Some(hex) = lower.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()?
    } else if let Some(binary) = lower.strip_prefix("0b") {
        u64::from_str_radix(binary, 2).ok()?
    } else if lower.len() > 1 && lower.starts_with('0') {
        u64::from_str_radix(&lower[1..], 8).ok()?
    } else {
        lower.parse::<u64>().ok()?
    };
    // A hexadecimal, octal or binary literal fills the type's width and
    // wraps to a negative number.
    let wrapped = match bits {
        64 => magnitude as i64,
        32 => magnitude as u32 as i32 as i64,
        _ => return None,
    };
    let signed = if negative {
        wrapped.wrapping_neg()
    } else {
        wrapped
    };
    Some(signed.to_string())
}

/// A constant's value with its `\uXXXX` escapes read, as jdtls shows it:
/// Java reads them before anything else (JLS 3.3), so `'\uFFFD'` is the
/// character itself. A backslash an odd number of backslashes before is
/// itself escaped, and an escape of half a surrogate pair is left written.
fn decoded_unicode_escapes(value: &str) -> String {
    if !value.contains("\\u") {
        return value.to_owned();
    }
    let characters: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    let mut backslashes = 0;
    // The code unit of an escape at `at` (a `\`), and where it ends.
    let escape = |at: usize| -> Option<(u32, usize)> {
        let mut cursor = at + 1;
        while characters.get(cursor) == Some(&'u') {
            cursor += 1;
        }
        let digits: String = characters.get(cursor..cursor + 4)?.iter().collect();
        if cursor == at + 1 || !digits.chars().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        Some((u32::from_str_radix(&digits, 16).ok()?, cursor + 4))
    };
    while index < characters.len() {
        let character = characters[index];
        if character == '\\'
            && backslashes % 2 == 0
            && let Some((unit, end)) = escape(index)
        {
            let (decoded, end) = match unit {
                0xD800..=0xDBFF => match characters.get(end) == Some(&'\\') {
                    true => match escape(end) {
                        Some((low @ 0xDC00..=0xDFFF, after)) => (
                            char::from_u32(0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00)),
                            after,
                        ),
                        _ => (None, end),
                    },
                    false => (None, end),
                },
                _ => (char::from_u32(unit), end),
            };
            if let Some(decoded) = decoded {
                out.push(decoded);
                index = end;
                backslashes = 0;
                continue;
            }
        }
        backslashes = if character == '\\' {
            backslashes + 1
        } else {
            0
        };
        out.push(character);
        index += 1;
    }
    out
}

/// What a field declaration assigns `name`, as written.
fn assigned_value<'a>(declaration: &'a Syn, name: &str) -> Option<&'a str> {
    declaration
        .all("variable_declarator")
        .find(|declarator| {
            declarator
                .child("name")
                .is_some_and(|named| named.text == name)
        })?
        .child("value")
        .map(|value| value.text.as_str())
}

/// Where a declaration is used: every identifier of the workspace that
/// means the same declaration. A use is found by resolving it, so a
/// comment, a string and a name of something else are left out by
/// construction.
impl Snapshot {
    pub fn uses_of(&self, declaration: &Found<'_>) -> Vec<(&Url, Position)> {
        self.uses_in(declaration, None)
    }

    /// [`Self::uses_of`] in one file, or in every file when none is given.
    /// Each file that spells the name is searched on a core of its own
    /// share: a name is resolved where it is written, and a workspace
    /// writes a popular type's name hundreds of times.
    pub fn uses_in<'a>(
        &'a self,
        declaration: &Found<'_>,
        only: Option<&Url>,
    ) -> Vec<(&'a Url, Position)> {
        let wanted = (&declaration.file.uri, declaration.selection());
        let name = declaration.name.text.as_str();
        // A library is read, not searched: its uses are not the workspace's.
        let files: Vec<&'a FileView> = self
            .files
            .iter()
            .filter(|file| !file.library && only.is_none_or(|only| file.uri == *only))
            .filter(|file| file.text.contains(name))
            .collect();
        let uses_in_file = |file: &&'a FileView| self.uses_in_file(file, name, wanted);
        // The largest files first, each taken by whichever core is free:
        // a few files hold most of the uses.
        let mut files = files;
        files.sort_by_key(|file| std::cmp::Reverse(file.text.len()));
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .min(files.len());
        let mut places: Vec<(&'a Url, Position)> = if threads <= 1 {
            files.iter().flat_map(uses_in_file).collect()
        } else {
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| {
                let searches: Vec<_> = (0..threads)
                    .map(|_| {
                        scope.spawn(|| {
                            let mut places = Vec::new();
                            loop {
                                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some(file) = files.get(index) else {
                                    break places;
                                };
                                places.extend(uses_in_file(file));
                            }
                        })
                    })
                    .collect();
                searches
                    .into_iter()
                    .flat_map(|search| search.join().unwrap_or_default())
                    .collect()
            })
        };
        places.sort_by(|left, right| (left.0.as_str(), left.1).cmp(&(right.0.as_str(), right.1)));
        places.dedup();
        places
    }

    /// [`Self::uses_of`] in the libraries' sources: where they write the
    /// name meaning the declaration.
    pub fn library_uses_of<'a>(&'a self, declaration: &Found<'_>) -> Vec<(&'a Url, Position)> {
        self.library_uses_of_any(&[declaration])
            .into_iter()
            .map(|(uri, at, _)| (uri, at))
            .collect()
    }

    /// [`Self::library_uses_of`] for several declarations of one name at
    /// once (a method and those it overrides or is overridden by), each
    /// use resolved once, with which of `declarations` it means.
    pub fn library_uses_of_any<'a>(
        &'a self,
        declarations: &[&Found<'_>],
    ) -> Vec<(&'a Url, Position, usize)> {
        if let [declaration] = declarations
            && let Some(uses) = self.library_uses_by_name(declaration)
        {
            return uses.into_iter().map(|(uri, at)| (uri, at, 0)).collect();
        }
        let mut files: Vec<&FileView> = Vec::new();
        for declaration in declarations {
            for file in self.library_files_for(declaration) {
                if !files.iter().any(|known| std::ptr::eq(*known, file)) {
                    files.push(file);
                }
            }
        }
        let Some(first) = declarations.first() else {
            return Vec::new();
        };
        let name = first.name.text.as_str();
        let wanted: Vec<(&Url, Position)> = declarations
            .iter()
            .map(|declaration| (&declaration.file.uri, declaration.selection()))
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .min(files.len().max(1));
        let chunk = files.len().div_ceil(threads).max(1);
        let wanted = &wanted;
        let mut places: Vec<(&'a Url, Position, usize)> = std::thread::scope(|scope| {
            let workers: Vec<_> = files
                .chunks(chunk)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .flat_map(|file| self.uses_in_file_any(file, name, wanted))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap_or_default())
                .collect()
        });
        places.sort_by(|left, right| (left.0.as_str(), left.1).cmp(&(right.0.as_str(), right.1)));
        places.dedup();
        // Sorted by file: each file's places are one run.
        let declared: Vec<&Url> = declarations
            .iter()
            .map(|declaration| &declaration.file.uri)
            .collect();
        places
            .chunk_by(|left, right| left.0 == right.0)
            .filter(|run| {
                let uri = run[0].0;
                declared.contains(&uri)
                    || self.file(uri).is_none_or(|file| {
                        places_beyond_imports(&file.text, run.iter().map(|(_, at, _)| *at))
                    })
            })
            .flatten()
            .copied()
            .collect()
    }

    /// What a type, or a field or enum constant of one, is to a search by
    /// name ([`crate::indexer::words::Named`]): its package, the types it
    /// is in, and its own name for a member. `None` for anything else, and
    /// for a private member, which only its own file can use.
    fn named_target(
        &self,
        declaration: &Found<'_>,
    ) -> Option<(String, Vec<String>, Option<String>, bool)> {
        let modifiers = declaration
            .node
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        if modifiers
            .split_whitespace()
            .any(|written| written == "private")
        {
            return None;
        }
        let package = self.package(declaration.file).unwrap_or_default();
        let path = path_to(&declaration.file.tree, declaration.name.start);
        let types: Vec<&Syn> = path
            .iter()
            .copied()
            .filter(|node| is_type_declaration(node))
            .collect();
        let owner: Vec<String> = types
            .iter()
            .filter_map(|node| node.child("name").map(|name| name.text.clone()))
            .collect();
        if is_type_declaration(declaration.node) {
            return (!owner.is_empty()).then_some((package, owner, None, false));
        }
        let is_field = matches!(
            declaration.node.kind.as_str(),
            "variable_declarator" | "field_declaration" | "constant_declaration" | "enum_constant"
        ) && path.iter().any(|node| {
            matches!(
                node.kind.as_str(),
                "field_declaration" | "constant_declaration" | "enum_constant"
            )
        });
        if !is_field || owner.is_empty() {
            return None;
        }
        Some((
            package,
            owner,
            Some(declaration.name.text.clone()),
            declaration.node.kind == "enum_constant",
        ))
    }

    /// The library files that write `member` and may mean the one `owner`
    /// declares: in its package, or writing its name (to import it,
    /// qualify with it, or name it as a supertype).
    ///
    /// An enum constant is also reached as a bare `case N:` in a switch
    /// over a value of its enum, which a file may get without naming the
    /// enum: those files are kept too.
    fn library_files_naming(
        &self,
        package: &str,
        owner: &str,
        member: &str,
        enum_constant: bool,
    ) -> Vec<(LibraryFile, String)> {
        let Some(libraries) = self.libraries.as_ref() else {
            return Vec::new();
        };
        libraries
            .files_containing(member)
            .into_iter()
            .filter(|(file, text)| {
                file.package == package
                    || writes_word(text, owner)
                    || (enum_constant && labels_case(text, member))
            })
            .collect()
    }

    /// The uses of a library type, or of a field or enum constant of one,
    /// in more library files than a search parses ([`LIBRARY_FILES_LIMIT`]):
    /// told from each file's tokens, package and imports
    /// ([`crate::indexer::words::named_uses`]), no file kept parsed. `None`
    /// where the files are few enough to parse and resolve, or for another
    /// kind of declaration: a method's calls need the receivers' types.
    fn library_uses_by_name<'a>(
        &'a self,
        declaration: &Found<'_>,
    ) -> Option<Vec<(&'a Url, Position)>> {
        if !declaration.file.library {
            return None;
        }
        let (package, owner, member, enum_constant) = self.named_target(declaration)?;
        let key = format!(
            "{package} {} {}",
            owner.join("."),
            member.as_deref().unwrap_or_default()
        );
        if let Some(known) = self.named_uses.get(&key) {
            return Some(known.iter().map(|(uri, at)| (uri, *at)).collect());
        }
        let libraries = self.libraries.as_ref()?;
        let name = member
            .as_deref()
            .unwrap_or_else(|| owner.last().map_or("", String::as_str));
        let mut candidates = match &member {
            Some(member) => self.library_files_naming(&package, &owner[0], member, enum_constant),
            None => libraries.files_containing(name),
        };
        if candidates.len() <= LIBRARY_FILES_LIMIT {
            return None;
        }
        // A file reaching the constant only through `case N:` cannot tell
        // from its tokens whose `N` it is: it is parsed and resolved.
        candidates.retain(|(file, _)| searches_uses_in(file));
        let (by_case, named_in): (Vec<_>, Vec<_>) =
            candidates.drain(..).partition(|(file, text)| {
                enum_constant && file.package != package && !writes_word(text, &owner[0])
            });
        let candidates = named_in;
        let owner_names: Vec<&str> = owner.iter().map(String::as_str).collect();
        let named = crate::indexer::words::Named {
            package: &package,
            owner: &owner_names,
            member: member.as_deref(),
            enum_constant,
        };
        let java: Vec<&(LibraryFile, String)> = candidates
            .iter()
            .filter(|(file, _)| {
                features(file.language).searches_library_sources() && searches_uses_in(file)
            })
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .min(java.len().max(1));
        let chunk = java.len().div_ceil(threads).max(1);
        let named = &named;
        let mut found: Vec<(Url, Position)> = std::thread::scope(|scope| {
            let workers: Vec<_> = java
                .chunks(chunk)
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut found = Vec::new();
                        for (file, text) in chunk {
                            let offsets = crate::indexer::words::named_uses(text, named);
                            let positions: Vec<Position> = offsets
                                .iter()
                                .map(|offset| crate::parser::position_of(text, *offset))
                                .collect();
                            if !places_beyond_imports(text, positions.iter().copied()) {
                                continue;
                            }
                            let Some(uri) = libraries.uri_of(file) else {
                                continue;
                            };
                            self.searched_files.insert(uri.clone(), file.clone());
                            found.extend(positions.into_iter().map(|at| (uri.clone(), at)));
                        }
                        found
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap_or_default())
                .collect()
        });
        // The declaration is one of its uses, as jdtls lists it.
        found.push((declaration.file.uri.clone(), declaration.selection()));
        if !by_case.is_empty() {
            let wanted = [(&declaration.file.uri, declaration.selection())];
            let by_case_key = format!("{key} by case");
            let files = self.library_files_where(by_case_key, move |_| by_case.clone());
            for file in files {
                found.extend(
                    self.uses_in_file_any(file, name, &wanted)
                        .into_iter()
                        .map(|(uri, at, _)| (uri.clone(), at)),
                );
            }
        }
        found.sort_by(|left, right| (left.0.as_str(), left.1).cmp(&(right.0.as_str(), right.1)));
        found.dedup();
        let known = self.named_uses.insert(key, found);
        Some(known.iter().map(|(uri, at)| (uri, *at)).collect())
    }

    /// The library files that may use a declaration: none for the
    /// workspace's (a library is compiled without it), its own file for a
    /// private member, its package for a package-private one, and else
    /// those calling or writing its name.
    fn library_files_for(&self, declaration: &Found<'_>) -> Vec<&FileView> {
        if !declaration.file.library {
            return Vec::new();
        }
        let name = declaration.name.text.as_str();
        let modifiers = declaration
            .node
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        let says = |word: &str| modifiers.split_whitespace().any(|written| written == word);
        let package = self.package(declaration.file).unwrap_or_default();
        let owner_is_interface = path_to(&declaration.file.tree, declaration.node.start)
            .iter()
            .rev()
            .filter(|node| !std::ptr::eq(**node, declaration.node))
            .find(|node| is_type_declaration(node))
            .is_some_and(|owner| {
                matches!(
                    owner.kind.as_str(),
                    "interface_declaration" | "annotation_type_declaration"
                )
            });
        // An enum constant is public without saying so.
        let package_private = !says("public")
            && !says("protected")
            && !owner_is_interface
            && declaration.node.kind != "enum_constant";
        let files = if says("private") {
            self.file(&declaration.file.uri).into_iter().collect()
        } else if is_callable(declaration.node)
            && declaration.node.kind != "constructor_declaration"
        {
            self.library_files_calling(name)
        } else if let Some((package, owner, Some(member), enum_constant)) =
            self.named_target(declaration)
        {
            // A field is used where its type is written too.
            let owner = owner[0].clone();
            self.library_files_where(format!("{member} with {owner} in {package}"), |_| {
                self.library_files_naming(&package, &owner, &member, enum_constant)
            })
        } else {
            self.library_files_containing(name)
        };
        files
            .into_iter()
            .filter(|file| !package_private || self.package(file).unwrap_or_default() == package)
            .filter(|file| {
                file.uri == declaration.file.uri
                    || self
                        .searched_files
                        .get(&file.uri)
                        .is_none_or(|searched| searches_uses_in(&searched))
            })
            .collect()
    }

    /// Where `file` writes `name` meaning one of the declarations at
    /// `wanted`, and which.
    fn uses_in_file_any<'a>(
        &'a self,
        file: &'a FileView,
        name: &str,
        wanted: &[(&Url, Position)],
    ) -> Vec<(&'a Url, Position, usize)> {
        let mut places = Vec::new();
        for node in file.tree.walk() {
            if !is_identifier(node) || node.text != name {
                continue;
            }
            let Some(found) = self.declaration_at(&file.uri, node.start) else {
                continue;
            };
            let here = (&found.file.uri, found.selection());
            if let Some(index) = wanted.iter().position(|wanted| *wanted == here) {
                places.push((&file.uri, node.start, index));
            }
        }
        places
    }

    /// Where `file` writes `name` meaning the declaration at `wanted`.
    fn uses_in_file<'a>(
        &'a self,
        file: &'a FileView,
        name: &str,
        wanted: (&Url, Position),
    ) -> Vec<(&'a Url, Position)> {
        let mut places = Vec::new();
        for node in file.tree.walk() {
            if !is_identifier(node) || node.text != name {
                continue;
            }
            let Some(found) = self.declaration_at(&file.uri, node.start) else {
                continue;
            };
            if (&found.file.uri, found.selection()) == wanted {
                places.push((&file.uri, node.start));
            }
        }
        places
    }

    /// Where the other language reaches a declaration by another name: a
    /// Kotlin property through its Java `getRadius()` and `setRadius()`,
    /// a Java getter read from Kotlin as the property `radius`. Only a
    /// search lists these: a rename has to write each one differently.
    pub fn accessor_uses_of<'a>(&'a self, declaration: &Found<'_>) -> Vec<(&'a Url, Position)> {
        let name = declaration.name.text.as_str();
        let Some((other, names)) = interop::accessor_names(
            declaration.file.language,
            name,
            is_kotlin_property(declaration.node),
            declaration.node.kind == "method_declaration"
                && parameters_of(declaration.node).is_empty(),
        ) else {
            return Vec::new();
        };
        let wanted = (&declaration.file.uri, declaration.selection());
        let mut places = Vec::new();
        for name in &names {
            for file in self.files.iter().filter(|file| {
                !file.library && file.language == other && file.text.contains(name.as_str())
            }) {
                places.extend(self.uses_in_file(file, name, wanted));
            }
        }
        places
    }
}

/// Where javadoc comments name a declaration — `{@link Type#member(String)}`,
/// `{@linkplain …}`, `{@value …}`, `@see`, `@throws` — which jdtls lists
/// among its references and renames with it.
impl Snapshot {
    pub fn javadoc_uses_of<'a>(&'a self, declaration: &Found<'_>) -> Vec<(&'a Url, Position)> {
        if !features(declaration.file.language).has_javadoc() {
            return Vec::new();
        }
        let wanted = (&declaration.file.uri, declaration.selection());
        let name = declaration.name.text.as_str();
        let mut places = Vec::new();
        for file in self
            .files
            .iter()
            .filter(|file| !file.library && file.text.contains(name))
        {
            if !features(file.language).has_javadoc() {
                continue;
            }
            for comment in file.tree.walk() {
                if comment.kind != "block_comment"
                    || !comment.text.starts_with("/**")
                    || !comment.text.contains(name)
                {
                    continue;
                }
                for (written, start) in javadoc_references(comment) {
                    for (at, found) in
                        self.javadoc_reference_names(file, comment, &written, start, name)
                    {
                        if (&found.file.uri, found.selection()) == wanted {
                            places.push((&file.uri, at));
                        }
                    }
                }
            }
        }
        places
    }

    /// The names called `name` in a javadoc reference written at `start`,
    /// each with what it means: the types of `pkg.Outer.Inner`, and the
    /// member after `#`, its overload picked by the parameter types written.
    fn javadoc_reference_names<'a>(
        &'a self,
        file: &'a FileView,
        comment: &Syn,
        written: &str,
        start: Position,
        name: &str,
    ) -> Vec<(Position, Found<'a>)> {
        let mut named = Vec::new();
        let (type_part, member_part) = match written.split_once('#') {
            Some((type_part, member)) => (type_part, Some(member)),
            None => (written, None),
        };
        let column_of = |offset: usize| Position {
            line: start.line,
            column: start.column + written[..offset].encode_utf16().count() as u32,
        };
        // A type named with its qualifier is reported where the qualifier
        // starts, as jdtls reports `org.demo.Outer.Inner`.
        let mut offset = 0;
        for segment in type_part.split('.') {
            if segment == name
                && let Some(found) = self.type_named(&type_part[..offset + segment.len()], file)
            {
                named.push((column_of(0), found));
            }
            offset += segment.len() + 1;
        }
        let Some(member) = member_part else {
            return named;
        };
        let (member_name, written_parameters) = match member.split_once('(') {
            Some((member_name, rest)) => (member_name, Some(rest.trim_end_matches(')'))),
            None => (member, None),
        };
        // The types of `#member(Document, int)` are references too.
        if let Some(written_parameters) = written_parameters {
            let mut offset = type_part.len() + 1 + member_name.len() + 1;
            for parameter in written_parameters.split(',') {
                let leading = parameter.len() - parameter.trim_start().len();
                let type_written = parameter.split_whitespace().next().unwrap_or_default();
                let raw = type_written
                    .split('<')
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches("...");
                let raw = raw.trim_end_matches("[]");
                if raw.rsplit('.').next() == Some(name)
                    && let Some(found) = self.type_named(raw, file)
                {
                    named.push((column_of(offset + leading), found));
                }
                offset += parameter.len() + 1;
            }
        }
        if member_name != name {
            return named;
        }
        let owner = if type_part.is_empty() {
            self.documented_type(file, comment)
        } else {
            self.type_named(type_part, file)
        };
        let Some(owner) = owner else {
            return named;
        };
        let candidates = self.members_called(&owner, name);
        let wanted_types: Option<Vec<String>> = written_parameters.map(|written_parameters| {
            written_parameters
                .split(',')
                .map(str::trim)
                .filter(|parameter| !parameter.is_empty())
                .map(|parameter| {
                    // `String name` or `java.lang.String`: the type, simply named.
                    let written = parameter.split_whitespace().next().unwrap_or(parameter);
                    let raw = written
                        .split('<')
                        .next()
                        .unwrap_or(written)
                        .trim_end_matches("...");
                    let simple = raw.rsplit('.').next().unwrap_or(raw);
                    format!(
                        "{simple}{}",
                        if written.ends_with("...") { "..." } else { "" }
                    )
                })
                .collect()
        });
        let chosen = candidates.into_iter().find(|candidate| {
            let Some(wanted_types) = &wanted_types else {
                return true;
            };
            if !matches!(
                candidate.node.kind.as_str(),
                "method_declaration" | "constructor_declaration"
            ) {
                return false;
            }
            let declared: Vec<String> = parameters(candidate.node, &Bindings::new())
                .into_iter()
                .map(|parameter| {
                    let raw = parameter
                        .written
                        .split('<')
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    let raw = raw.rsplit('.').next().unwrap_or_default().to_owned();
                    let dimensions = "[]".repeat(parameter.written.matches("[]").count());
                    let raw = raw.trim_end_matches("[]").to_owned();
                    if parameter.spread {
                        format!("{raw}{dimensions}...")
                    } else {
                        format!("{raw}{dimensions}")
                    }
                })
                .collect();
            declared == *wanted_types
        });
        if let Some(chosen) = chosen {
            named.push((column_of(type_part.len() + 1), chosen));
        }
        named
    }

    /// The type a javadoc's `#member` belongs to: the type it documents,
    /// else the one it is written in.
    fn documented_type<'a>(&'a self, file: &'a FileView, comment: &Syn) -> Option<Found<'a>> {
        let after = path_to(&file.tree, comment.start)
            .into_iter()
            .rev()
            .find_map(|parent| {
                let index = parent
                    .children
                    .iter()
                    .position(|child| child.start == comment.start && child.kind == comment.kind)?;
                parent.children[index + 1..]
                    .iter()
                    .find(|next| !matches!(next.kind.as_str(), "line_comment" | "block_comment"))
            });
        if let Some(documented) = after.filter(|node| is_type_declaration(node)) {
            return self.enclosing(file, documented.child("name")?.start);
        }
        self.enclosing(file, comment.start)
    }
}

/// The references a javadoc comment writes, each with where it starts:
/// what follows `{@link`, `{@linkplain`, `{@value`, `@see`, `@throws` and
/// `@exception`, on the same line or the next.
fn javadoc_references(comment: &Syn) -> Vec<(String, Position)> {
    const TAGS: &[&str] = &[
        "{@link",
        "{@linkplain",
        "{@value",
        "@see",
        "@throws",
        "@exception",
    ];
    let text = &comment.text;
    let mut found = Vec::new();
    let position_of = |offset: usize| {
        let before = &text[..offset];
        let line = before.matches('\n').count() as u32;
        let line_start = before.rfind('\n').map_or(0, |at| at + 1);
        let column = before[line_start..].encode_utf16().count() as u32;
        if line == 0 {
            Position {
                line: comment.start.line,
                column: comment.start.column + column,
            }
        } else {
            Position {
                line: comment.start.line + line,
                column,
            }
        }
    };
    for tag in TAGS {
        let mut from = 0;
        while let Some(at) = text[from..].find(tag) {
            let after = from + at + tag.len();
            from = after;
            // `{@link` must not be the start of `{@linkplain`.
            if text[after..].starts_with(|character: char| character.is_alphanumeric()) {
                continue;
            }
            // Spaces, and a line break with the next line's margin.
            let mut start = after;
            let bytes = text.as_bytes();
            let mut crossed = false;
            while start < text.len() {
                match bytes[start] {
                    b' ' | b'\t' | b'\r' => start += 1,
                    b'\n' if !crossed => {
                        crossed = true;
                        start += 1;
                        while start < text.len() && matches!(bytes[start], b' ' | b'\t') {
                            start += 1;
                        }
                        if text[start..].starts_with('*') && !text[start..].starts_with("*/") {
                            start += 1;
                        }
                    }
                    _ => break,
                }
            }
            let mut end = start;
            let mut depth = 0usize;
            for (offset, character) in text[start..].char_indices() {
                match character {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    '}' if depth == 0 => break,
                    _ if character.is_whitespace() && depth == 0 => break,
                    _ => {}
                }
                end = start + offset + character.len_utf8();
            }
            let written = text[start..end].replace(['\n', '\r', '*'], " ");
            let written: String = written.split_whitespace().collect::<Vec<_>>().join(" ");
            if !written.is_empty() && !written.starts_with('"') && !written.starts_with('<') {
                found.push((written, position_of(start)));
            }
        }
    }
    found
}

/// A rename changes one name, but a name can be two declarations tied
/// together: a class and its constructors, a record component and its
/// accessor, a method and the ones it overrides or is overridden by.
impl Snapshot {
    pub fn tied_to<'a>(&'a self, found: &Found<'a>) -> Vec<Found<'a>> {
        let mut tied = vec![Found {
            file: found.file,
            node: found.node,
            name: found.name,
            bindings: Bindings::new(),
        }];
        match found.node.kind.as_str() {
            "class_declaration" | "record_declaration" => {
                let constructors = members_of(found.node)
                    .into_iter()
                    .filter(|(member, named)| {
                        is_constructor(member) && named.text == found.name.text
                    })
                    .map(|(member, named)| Found {
                        file: found.file,
                        node: member,
                        name: named,
                        bindings: Bindings::new(),
                    });
                tied.extend(constructors);
            }
            "constructor_declaration" | "compact_constructor_declaration" => {
                let class = self.owning_type(found);
                tied.extend(class);
            }
            "method_declaration" if features(found.file.language).renames_overriders_together() => {
                // Every method an override ties it to, however far: renaming
                // one renames them all, as jdtls renames the ripple.
                let mut queue = vec![found.clone()];
                while let Some(method) = queue.pop() {
                    for related in self.dispatching_to(&method) {
                        let place = (&related.file.uri, related.selection());
                        if tied
                            .iter()
                            .any(|seen| (&seen.file.uri, seen.selection()) == place)
                        {
                            continue;
                        }
                        tied.push(related.clone());
                        queue.push(related);
                    }
                    if tied.len() > 256 {
                        break;
                    }
                }
                tied.extend(self.accessed_component(found));
            }
            "method_declaration" => {
                tied.extend(self.overrides_of(found));
                tied.extend(self.accessed_component(found));
            }
            "formal_parameter" => {
                if self.is_record_component(found) {
                    tied.extend(self.accessor_of(found));
                } else if let Some(component) = self.component_named(found) {
                    tied.extend(self.accessor_of(&component));
                    tied.push(component);
                }
            }
            _ => {}
        }
        tied
    }

    /// The type a member is declared in.
    /// The type a member is declared in.
    pub fn owner_of<'a>(&'a self, member: &Found<'a>) -> Option<Found<'a>> {
        self.owning_type(member)
    }

    /// The getter and the setter Lombok generated for a field: what jdtls
    /// lists the calls of among a field's references
    /// (`java.references.includeAccessors`, on by default). An accessor
    /// written by hand is left out, as jdtls leaves it out, unless it says
    /// it was generated by Lombok (`@Generated("lombok")`, delomboked).
    pub fn accessors_of<'a>(&'a self, field: &Found<'a>) -> Vec<Found<'a>> {
        let path = path_to(&field.file.tree, field.name.start);
        let Some(declaration) = path.iter().rev().nth(2).filter(|declaration| {
            declaration.kind == "field_declaration"
                && matches!(
                    field.node.kind.as_str(),
                    "variable_declarator" | "field_declaration"
                )
        }) else {
            return Vec::new();
        };
        let Some(owner) = self.owning_type(field) else {
            return Vec::new();
        };
        let written_type = declaration
            .child("type")
            .map_or("", |written| written.text.as_str());
        let (getter, setter) =
            crate::parser::java::lombok::accessor_names(&field.name.text, written_type);
        // A `boolean`'s getter may be `getActive` as well as `isActive`.
        let plain_getter = getter
            .strip_prefix("is")
            .map_or_else(|| getter.clone(), |rest| format!("get{rest}"));
        // `@Builder`'s setter of the field, named as the field is.
        let builder_setters = nested_types(owner.node)
            .into_iter()
            .filter(|nested| nested.is_generated())
            .flat_map(members_of)
            .filter(|(member, named)| {
                member.kind == "method_declaration"
                    && parameters_of(member).len() == 1
                    && named.text == field.name.text
            });
        members_of(owner.node)
            .into_iter()
            .filter(|(member, named)| {
                let generated = member.is_generated() || is_lombok_generated(member);
                generated
                    && member.kind == "method_declaration"
                    && match parameters_of(member).len() {
                        0 => named.text == getter || named.text == plain_getter,
                        1 => named.text == setter,
                        _ => false,
                    }
            })
            .chain(builder_setters)
            .map(|(member, name)| Found {
                file: field.file,
                node: member,
                name,
                bindings: field.bindings.clone(),
            })
            .collect()
    }

    fn owning_type<'a>(&'a self, member: &Found<'a>) -> Option<Found<'a>> {
        let path = path_to(&member.file.tree, member.name.start);
        let declaration = path.iter().rev().find(|node| is_type_declaration(node))?;
        Some(Found {
            file: member.file,
            node: declaration,
            name: declaration.child("name")?,
            bindings: Bindings::new(),
        })
    }

    /// Whether a parameter is a record's component, not a method's.
    fn is_record_component(&self, parameter: &Found<'_>) -> bool {
        self.owning_type(parameter).is_some_and(|owner| {
            owner.node.kind == "record_declaration"
                && components_of(owner.node)
                    .iter()
                    .any(|(_, named)| named.start == parameter.name.start)
        })
    }

    /// The component a canonical constructor's parameter stands for: a
    /// record's own constructor names its components.
    fn component_named<'a>(&'a self, parameter: &Found<'a>) -> Option<Found<'a>> {
        let path = path_to(&parameter.file.tree, parameter.name.start);
        let in_a_constructor = path.iter().rev().any(|node| is_constructor(node));
        if !in_a_constructor {
            return None;
        }
        let owner = self.owning_type(parameter)?;
        if owner.node.kind != "record_declaration" {
            return None;
        }
        let (component, named) = components_of(owner.node)
            .into_iter()
            .find(|(_, named)| named.text == parameter.name.text)?;
        Some(Found {
            file: owner.file,
            node: component,
            name: named,
            bindings: Bindings::new(),
        })
    }

    /// The accessor a record component is read through, where the record
    /// writes one out.
    fn accessor_of<'a>(&'a self, component: &Found<'a>) -> Option<Found<'a>> {
        let owner = self.owning_type(component)?;
        let (member, named) = members_of(owner.node).into_iter().find(|(member, named)| {
            member.kind == "method_declaration"
                && named.text == component.name.text
                && parameters_of(member).is_empty()
        })?;
        Some(Found {
            file: owner.file,
            node: member,
            name: named,
            bindings: Bindings::new(),
        })
    }

    /// The component an accessor reads, where the method is one.
    fn accessed_component<'a>(&'a self, accessor: &Found<'a>) -> Option<Found<'a>> {
        if !parameters_of(accessor.node).is_empty() {
            return None;
        }
        let owner = self.owning_type(accessor)?;
        if owner.node.kind != "record_declaration" {
            return None;
        }
        let (component, named) = components_of(owner.node)
            .into_iter()
            .find(|(_, named)| named.text == accessor.name.text)?;
        Some(Found {
            file: owner.file,
            node: component,
            name: named,
            bindings: Bindings::new(),
        })
    }

    /// Every method of the same name and arity declared by a type tied to
    /// this one by inheritance — what jdtls renames along with an override.
    pub fn overrides_of<'a>(&'a self, method: &Found<'a>) -> Vec<Found<'a>> {
        let Some(owner) = self.owning_type(method) else {
            return Vec::new();
        };
        let arity = parameters_of(method.node).len();
        let family = self.hierarchy_of(&owner);
        let mut found = Vec::new();
        for relative in family {
            for (member, named) in members_of(relative.node) {
                let same = member.kind == "method_declaration"
                    && named.text == method.name.text
                    && parameters_of(member).len() == arity
                    && named.start != method.name.start;
                if same {
                    found.push(Found {
                        file: relative.file,
                        node: member,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        found
    }

    /// The methods up `method`'s supertypes that it overrides, whose calls
    /// may run it: what jdtls's incoming calls count besides its own.
    /// An abstract method's (one without a body) are counted down its
    /// subtypes too: calls of its implementations.
    pub fn overridden_by_call<'a>(&'a self, method: &Found<'a>) -> Vec<Found<'a>> {
        let is_abstract =
            method.node.kind == "method_declaration" && method.node.child("body").is_none();
        self.dispatching(method, is_abstract)
    }

    /// Whether a library's member can be called from `file`: a package-private
    /// one of the JDK (`AbstractStringBuilder.append(AbstractStringBuilder)`)
    /// only from its own package, as jdtls offers them.
    pub fn library_member_accessible(&self, candidate: &Found<'_>, file: &FileView) -> bool {
        if !candidate.file.library {
            return true;
        }
        let modifiers = candidate
            .node
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        let words: Vec<&str> = modifiers.split_whitespace().collect();
        if words
            .iter()
            .any(|word| matches!(*word, "public" | "protected"))
        {
            return true;
        }
        let in_interface = path_to(&candidate.file.tree, candidate.node.start)
            .into_iter()
            .rev()
            .find(|node| is_type_declaration(node) && !std::ptr::eq(*node, candidate.node))
            .is_some_and(|owner| {
                matches!(
                    owner.kind.as_str(),
                    "interface_declaration" | "annotation_type_declaration"
                )
            });
        if in_interface && !words.contains(&"private") {
            return true;
        }
        !words.contains(&"private") && self.package(candidate.file) == self.package(file)
    }

    /// Whether a method overrides one every class has from `Object`
    /// (`clone()`, `equals(Object)`), which no supertype list names.
    pub fn overrides_object(&self, method: &Found<'_>) -> bool {
        !method.file.library && self.object_method_overridden(method).is_some()
    }

    /// The method of `Object` a method overrides (`toString()`).
    fn object_method_overridden<'a>(&'a self, method: &Found<'a>) -> Option<Found<'a>> {
        if method.node.kind != "method_declaration" {
            return None;
        }
        let object = self.type_named("java.lang.Object", method.file)?;
        if object.file.uri == method.file.uri {
            return None;
        }
        let wanted = self.erased_parameter_types(method);
        members_of(object.node)
            .into_iter()
            .find_map(|(member, named)| {
                let candidate = Found {
                    file: object.file,
                    node: member,
                    name: named,
                    bindings: Bindings::new(),
                };
                (member.kind == "method_declaration"
                    && named.text == method.name.text
                    && self.erased_parameter_types(&candidate) == wanted)
                    .then_some(candidate)
            })
    }

    /// The method whose Javadoc a method without one shows: the one it
    /// overrides, `Object`'s among them.
    fn documenting_overridden<'a>(&'a self, method: &Found<'a>) -> Option<Found<'a>> {
        self.overridden(method)
            .or_else(|| self.object_method_overridden(method))
    }

    /// The methods whose calls may run `method`, as jdtls counts them among
    /// its references: the ones it overrides up its supertypes and the ones
    /// overriding it down its subtypes, with the same parameter types — not
    /// a sibling's, and none for a static or private method.
    pub fn dispatching_to<'a>(&'a self, method: &Found<'a>) -> Vec<Found<'a>> {
        self.dispatching(method, true)
    }

    /// [`Self::dispatching_to`], the overriding methods down the subtypes
    /// only where `down` asks for them.
    fn dispatching<'a>(&'a self, method: &Found<'a>, down: bool) -> Vec<Found<'a>> {
        if method.node.kind != "method_declaration" {
            return Vec::new();
        }
        let modifiers = method
            .node
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        if modifiers
            .split_whitespace()
            .any(|word| word == "static" || word == "private")
        {
            return Vec::new();
        }
        let Some(owner) = self.owning_type(method) else {
            return Vec::new();
        };
        let mut related: Vec<Found<'a>> = Vec::new();
        let mut seen = vec![(owner.file.uri.clone(), owner.name.start)];
        let mut queue: std::collections::VecDeque<Found<'a>> = self.supertypes(&owner).into();
        while let Some(supertype) = queue.pop_front() {
            let place = (supertype.file.uri.clone(), supertype.name.start);
            if seen.contains(&place) || seen.len() > 64 {
                continue;
            }
            seen.push(place);
            queue.extend(self.supertypes(&supertype));
            related.push(supertype);
        }
        if down {
            related.extend(self.subtypes_of(&owner));
        }
        let wanted = self.erased_parameter_types(method);
        let mut found = Vec::new();
        for relative in related {
            for (member, named) in members_of(relative.node) {
                if member.kind != "method_declaration" || named.text != method.name.text {
                    continue;
                }
                let candidate = Found {
                    file: relative.file,
                    node: member,
                    name: named,
                    bindings: Bindings::new(),
                };
                if self.erased_parameter_types(&candidate) == wanted {
                    found.push(candidate);
                }
            }
        }
        found
    }

    /// A method's parameter types with their arguments dropped, and a type
    /// variable of the method or its type as `?`: what two overriding
    /// declarations agree on however each names its type parameters.
    /// [`Self::erased_parameter_types`], but a type variable the method
    /// declares itself is its bound (`Appendable` of `<T extends Appendable>
    /// T html(T a)`, `Object` without one): what a method's signature is
    /// after erasure, which `html(String)` is not an override of.
    pub(crate) fn erased_parameter_types_by_bound(&self, method: &Found<'_>) -> Vec<String> {
        let own: Vec<(String, String)> = method
            .node
            .child("type_parameters")
            .map(|parameters| {
                parameters
                    .all("type_parameter")
                    .filter_map(|parameter| {
                        let name = parameter.first("type_identifier")?.text.clone();
                        let bound = parameter
                            .first("type_bound")
                            .and_then(|bound| {
                                bound
                                    .children
                                    .iter()
                                    .find(|child| !matches!(child.kind.as_str(), "extends" | "&"))
                            })
                            .map_or_else(|| "Object".to_owned(), |bound| type_of_node(bound).name);
                        Some((name, bound))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let by_variable = self.erased_parameter_types(method);
        let written = parameters(method.node, &Bindings::new());
        by_variable
            .into_iter()
            .zip(written)
            .map(|(erased, parameter)| {
                let raw = parameter.written.split('<').next().unwrap_or_default();
                let raw = raw.trim_end_matches("[]");
                match own.iter().find(|(name, _)| name == raw) {
                    Some((_, bound)) => format!(
                        "{bound}{}{}",
                        "[]".repeat(parameter.written.matches("[]").count()),
                        if parameter.spread { "..." } else { "" }
                    ),
                    None => erased,
                }
            })
            .collect()
    }

    pub(crate) fn erased_parameter_types(&self, method: &Found<'_>) -> Vec<String> {
        let mut variables = type_parameter_names(method.node);
        if let Some(owner) = self.owning_type(method) {
            variables.extend(type_parameter_names(owner.node));
        }
        parameters(method.node, &Bindings::new())
            .into_iter()
            .map(|parameter| {
                let raw = parameter.written.split('<').next().unwrap_or_default();
                let dimensions = parameter.written.matches("[]").count();
                let raw = raw.trim_end_matches("[]");
                let raw = raw.rsplit('.').next().unwrap_or(raw);
                let name = if variables.iter().any(|variable| variable == raw) {
                    "?"
                } else {
                    raw
                };
                format!(
                    "{name}{}{}",
                    "[]".repeat(dimensions),
                    if parameter.spread { "..." } else { "" }
                )
            })
            .collect()
    }

    /// The method `method` overrides or implements, at the top of the
    /// chain — what jdtls answers a declaration request with.
    pub fn overridden<'a>(&'a self, method: &Found<'a>) -> Option<Found<'a>> {
        if method.node.kind != "method_declaration" {
            return None;
        }
        // The original declaration, which overrides nothing itself, as
        // JDT's `findDeclaringMethod` finds it: `InputStream.read`, not the
        // `FilterInputStream.read` between.
        let mut declaring = self.overridden_once(method)?;
        for _ in 0..16 {
            match self.overridden_once(&declaring) {
                Some(above) => declaring = above,
                None => break,
            }
        }
        Some(declaring)
    }

    /// The nearest method `method` overrides, the superclass's side first.
    fn overridden_once<'a>(&'a self, method: &Found<'a>) -> Option<Found<'a>> {
        self.overridden_in(method, None)
    }

    /// [`Self::overridden_once`], among the interfaces' methods only where
    /// `interface` is `Some(true)`, among the classes' where `Some(false)`.
    fn overridden_in<'a>(
        &'a self,
        method: &Found<'a>,
        interface: Option<bool>,
    ) -> Option<Found<'a>> {
        let owner = self.owning_type(method)?;
        let wanted = self.erased_parameter_types(method);
        let mut seen = vec![(owner.file.uri.clone(), owner.name.start)];
        let mut queue: std::collections::VecDeque<Found<'a>> = self.supertypes(&owner).into();
        while let Some(supertype) = queue.pop_front() {
            let place = (supertype.file.uri.clone(), supertype.name.start);
            if seen.contains(&place) {
                continue;
            }
            seen.push(place);
            // `setValue(String)` overrides `Map.Entry`'s `setValue(V)`.
            let same = members_of(supertype.node)
                .into_iter()
                .find(|(member, named)| {
                    member.kind == "method_declaration"
                        && named.text == method.name.text
                        && same_erasure(
                            &self.erased_parameter_types(&Found {
                                file: supertype.file,
                                node: member,
                                name: named,
                                bindings: Bindings::new(),
                            }),
                            &wanted,
                        )
                });
            let wanted_kind = interface.is_none_or(|interface| {
                interface
                    == matches!(
                        supertype.node.kind.as_str(),
                        "interface_declaration" | "annotation_type_declaration"
                    )
            });
            if let Some((member, named)) = same.filter(|_| wanted_kind) {
                return Some(Found {
                    file: supertype.file,
                    node: member,
                    name: named,
                    bindings: Bindings::new(),
                });
            }
            queue.extend(self.supertypes(&supertype));
        }
        None
    }

    /// Every type reachable from this one by `extends`/`implements`, up or
    /// down, however far.
    fn hierarchy_of<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let mut family: Vec<(&Url, Position)> = vec![(&of.file.uri, of.name.start)];
        let mut grew = true;
        while grew {
            grew = false;
            for file in &self.files {
                for (_, declaration) in types_of(file) {
                    let Some(named) = declaration.child("name") else {
                        continue;
                    };
                    let here = (&file.uri, named.start);
                    let found = Found {
                        file,
                        node: declaration,
                        name: named,
                        bindings: Bindings::new(),
                    };
                    let supertypes: Vec<(&Url, Position)> = self
                        .supertypes(&found)
                        .iter()
                        .map(|supertype| (&supertype.file.uri, supertype.name.start))
                        .collect();
                    let touches = family.contains(&here)
                        || supertypes.iter().any(|edge| family.contains(edge));
                    if !touches {
                        continue;
                    }
                    for place in std::iter::once(here).chain(supertypes) {
                        if !family.contains(&place) {
                            family.push(place);
                            grew = true;
                        }
                    }
                }
            }
        }
        family
            .into_iter()
            .filter_map(|(uri, at)| {
                let file = self.file(uri)?;
                let declaration = types_of(file)
                    .into_iter()
                    .map(|(_, declaration)| declaration)
                    .find(|declaration| {
                        declaration
                            .child("name")
                            .is_some_and(|named| named.start == at)
                    })?;
                Some(Found {
                    file,
                    node: declaration,
                    name: declaration.child("name")?,
                    bindings: Bindings::new(),
                })
            })
            .collect()
    }
}

fn is_constructor(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "constructor_declaration" | "compact_constructor_declaration"
    )
}

impl Snapshot {
    /// Where a javadoc `@param` names a parameter: a rename changes the
    /// tag with it.
    pub fn javadoc_tags_of(&self, found: &Found<'_>) -> Vec<(&Url, Position)> {
        let is_parameter = matches!(
            found.node.kind.as_str(),
            "formal_parameter" | "spread_parameter"
        );
        if !is_parameter {
            return Vec::new();
        }
        let Some(method) = path_to(&found.file.tree, found.name.start)
            .into_iter()
            .rev()
            .find(|node| {
                matches!(
                    node.kind.as_str(),
                    "method_declaration" | "constructor_declaration"
                )
            })
        else {
            return Vec::new();
        };
        let Some(comment) = self.comment_above(found.file, method) else {
            return Vec::new();
        };
        let wanted = format!("@param {}", found.name.text);
        comment
            .text
            .lines()
            .enumerate()
            .filter_map(|(index, line)| {
                let tag = line.find(&wanted)?;
                let is_the_whole_word = line[tag + wanted.len()..]
                    .chars()
                    .next()
                    .is_none_or(|next| !next.is_alphanumeric() && next != '_');
                is_the_whole_word.then(|| {
                    let column = line[..tag].encode_utf16().count() as u32
                        + "@param ".encode_utf16().count() as u32;
                    (
                        &self.file(&found.file.uri).expect("the file is open").uri,
                        Position {
                            line: comment.start.line + index as u32,
                            column: if index == 0 {
                                comment.start.column + column
                            } else {
                                column
                            },
                        },
                    )
                })
            })
            .collect()
    }

    /// The block comment directly above a declaration.
    /// The block comment right above a declaration: the last one before
    /// it with nothing but blank space between.
    fn comment_above<'a>(&self, file: &'a FileView, declaration: &Syn) -> Option<&'a Syn> {
        let comment = file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "block_comment" && node.end <= declaration.start)
            .max_by_key(|comment| comment.end)?;
        let lines: Vec<&str> = file.text.lines().collect();
        let between = (comment.end.line..=declaration.start.line).all(|line| {
            let Some(text) = lines.get(line as usize) else {
                return true;
            };
            let from = if line == comment.end.line {
                comment.end.column as usize
            } else {
                0
            };
            let to = if line == declaration.start.line {
                declaration.start.column as usize
            } else {
                usize::MAX
            };
            // A line comment between them (`// Implicitly …`) leaves the
            // Javadoc the declaration's, as JDT reads it.
            let text: String = text
                .chars()
                .skip(from)
                .take(to.saturating_sub(from))
                .collect();
            let code = text.split("//").next().unwrap_or_default();
            code.chars().all(char::is_whitespace)
        });
        between.then_some(comment)
    }
}

/// What implements what: the subtypes of a type, and the methods that
/// implement a method.
impl Snapshot {
    /// Every type declared below `of`, however deep.
    pub fn subtypes_of<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let wanted = (&of.file.uri, of.name.start);
        let extending = self.extending.get_or_init(|| {
            let mut listed = Vec::new();
            for (index, file) in self.files.iter().enumerate() {
                if !file.library {
                    extending_paths(&file.tree, &mut Vec::new(), &mut |path| {
                        listed.push((index, path))
                    });
                }
            }
            listed
        });
        let mut below = Vec::new();
        for (index, path) in extending {
            let file = &self.files[*index];
            let Some(declaration) = at_path(&file.tree, path) else {
                continue;
            };
            let named = if is_anonymous_class(declaration) {
                declaration.child("type")
            } else {
                declaration.child("name")
            };
            let Some(named) = named else {
                continue;
            };
            if (&file.uri, named.start) == wanted {
                continue;
            }
            let candidate = Found {
                file,
                node: declaration,
                name: named,
                bindings: Bindings::new(),
            };
            // Through a library type too: `extends ArrayList` is a
            // `Collection`.
            if self
                .ancestors(&candidate)
                .iter()
                .any(|(uri, at)| (uri, *at) == (wanted.0, wanted.1))
            {
                below.push(candidate);
            }
        }
        below
    }

    /// The types below `of` in the workspace, and in Java in the
    /// libraries too.
    pub fn subtypes_everywhere<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let mut below = self.subtypes_of(of);
        if features(of.file.language).searches_library_sources() {
            below.extend(self.library_subtypes_of(of, false));
        }
        below
    }

    /// The library types below `of`: those naming it among their
    /// supertypes, then those naming one of them, and so on — each found
    /// from the library files that write its name. Only the first ones
    /// with `direct`.
    pub fn library_subtypes_of<'a>(&'a self, of: &Found<'a>, direct: bool) -> Vec<Found<'a>> {
        let mut found: Vec<Found<'a>> = Vec::new();
        let mut queue = vec![of.clone()];
        let mut seen: Vec<(Url, Position)> = vec![(of.file.uri.clone(), of.name.start)];
        while let Some(above) = queue.pop() {
            let place = (&above.file.uri, above.name.start);
            let name = above
                .name
                .text
                .split('<')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned();
            for file in self.library_files_extending(&name) {
                let declarations = file.tree.walk().into_iter().filter_map(|node| {
                    let named = if is_type_declaration(node) {
                        node.child("name")?
                    } else if is_anonymous_class(node) {
                        node.child("type")?
                    } else {
                        return None;
                    };
                    // A cheap look before resolving: the name is written in
                    // what it extends.
                    let lists = node.children.iter().filter(|child| {
                        matches!(
                            child.kind.as_str(),
                            "superclass"
                                | "super_interfaces"
                                | "extends_interfaces"
                                | "interface_type_list"
                        )
                    });
                    let names_it = if is_anonymous_class(node) {
                        named.text.contains(name.as_str())
                    } else {
                        lists
                            .into_iter()
                            .any(|list| list.text.contains(name.as_str()))
                    };
                    names_it.then_some((node, named))
                });
                for (node, named) in declarations {
                    let candidate = Found {
                        file,
                        node,
                        name: named,
                        bindings: Bindings::new(),
                    };
                    let here = (candidate.file.uri.clone(), candidate.name.start);
                    if seen.contains(&here) {
                        continue;
                    }
                    let extends_it = self
                        .supertypes(&candidate)
                        .iter()
                        .any(|supertype| (&supertype.file.uri, supertype.name.start) == place);
                    if extends_it {
                        seen.push(here);
                        if !direct && !is_anonymous_class(candidate.node) {
                            queue.push(candidate.clone());
                        }
                        found.push(candidate);
                    }
                }
            }
            if seen.len() > 5000 {
                break;
            }
        }
        found
    }

    /// Every type above `of`, however far, as places; worked out once per
    /// snapshot.
    fn ancestors(&self, of: &Found<'_>) -> &[(Url, Position)] {
        let key = std::ptr::from_ref(of.node) as usize;
        if let Some(known) = self.ancestors.get(&key) {
            return known;
        }
        let mut seen: Vec<(Url, Position)> = Vec::new();
        let mut queue: std::collections::VecDeque<Found<'_>> = self.supertypes(of).into();
        while let Some(supertype) = queue.pop_front() {
            let place = (supertype.file.uri.clone(), supertype.name.start);
            if seen.contains(&place) || seen.len() > 64 {
                continue;
            }
            seen.push(place);
            queue.extend(self.supertypes(&supertype));
        }
        self.ancestors.insert(key, seen)
    }

    /// The declarations `textDocument/implementation` answers with: the
    /// subtypes of a type, the methods implementing a method. A use of a
    /// type names the type too; its declaration does not.
    pub fn implementations_at(&self, uri: &Url, at: Position) -> Vec<Found<'_>> {
        let Some(found) = self.declaration_at(uri, at) else {
            return Vec::new();
        };
        let Some(file) = self.file(uri) else {
            return Vec::new();
        };
        let at_its_declaration =
            found.file.uri == *uri && (found.name.covers(at) || found.name.end == at);
        // `new Point(…)` of a constructor Point declares is that
        // constructor, as jdtls answers it; of one it does not declare, the
        // class (below).
        if is_constructor(found.node) {
            if at_its_declaration {
                return Vec::new();
            }
            return vec![Found {
                file: found.file,
                node: found.node,
                name: found.name,
                bindings: Bindings::new(),
            }];
        }
        let itself = || Found {
            file: found.file,
            node: found.node,
            name: found.name,
            bindings: Bindings::new(),
        };
        if is_type_declaration(found.node) {
            // A use of a class names the class too; an interface or an
            // abstract class only when nothing is below it.
            let mut answer = Vec::new();
            let concrete = found.node.kind != "interface_declaration"
                && found.node.kind != "annotation_type_declaration"
                && !found.node.first("modifiers").is_some_and(|modifiers| {
                    modifiers
                        .text
                        .split_whitespace()
                        .any(|word| word == "abstract")
                });
            if !at_its_declaration && concrete {
                answer.push(itself());
            }
            answer.extend(self.subtypes_everywhere(&found));
            if answer.is_empty() && !at_its_declaration {
                answer.push(itself());
            }
            return answer;
        }
        if found.node.kind != "method_declaration" {
            return Vec::new();
        }
        // `super.m()` names one method: the one it calls.
        let through_super = path_to(&file.tree, at)
            .iter()
            .any(|node| node.children.iter().any(|child| child.kind == "super"));
        let mut answer = Vec::new();
        if !is_abstract(found.node) && !at_its_declaration {
            answer.push(itself());
        }
        if through_super {
            return answer;
        }
        let Some(owner) = self.owning_type(&found) else {
            return answer;
        };
        let wanted = self.erased_parameter_types(&found);
        for subtype in self.subtypes_everywhere(&owner) {
            let implementing = members_of(subtype.node)
                .into_iter()
                .find(|(member, named)| {
                    member.kind == "method_declaration"
                        && named.text == found.name.text
                        && !is_abstract(member)
                        && self.erased_parameter_types(&Found {
                            file: subtype.file,
                            node: member,
                            name: named,
                            bindings: Bindings::new(),
                        }) == wanted
                });
            if let Some((member, named)) = implementing {
                answer.push(Found {
                    file: subtype.file,
                    node: member,
                    name: named,
                    bindings: Bindings::new(),
                });
            }
        }
        if answer.is_empty() && !at_its_declaration {
            answer.push(found);
        }
        answer
    }
}

/// A method with no body of its own.
fn is_abstract(method: &Syn) -> bool {
    method.child("body").is_none()
}

/// What a call could mean, for signature help.
impl Snapshot {
    /// Every method of a type and its supertypes called `name`.
    pub fn members_called<'a>(&'a self, of: &Found<'a>, name: &str) -> Vec<Found<'a>> {
        let mut found = Vec::new();
        self.members_named(of, name, &mut found, &mut 0);
        found
    }

    /// The constructors of a type: the ones it declares, the canonical one
    /// of a record, or the default one. A constructor `from` cannot call
    /// is left out: a private one outside its file, a package-private one
    /// outside its package, and a protected one there too unless it is
    /// called as `super(…)`.
    pub fn constructors_of<'a>(
        &'a self,
        of: &Found<'a>,
        from: &FileView,
        as_super: bool,
    ) -> Vec<Found<'a>> {
        let same_package = self.package(of.file) == self.package(from);
        let declared: Vec<Found<'a>> = members_of(of.node)
            .into_iter()
            .filter(|(member, _)| member.kind == "constructor_declaration")
            .filter(|(member, _)| {
                let says = |word: &str| {
                    member.first("modifiers").is_some_and(|modifiers| {
                        modifiers
                            .text
                            .split_whitespace()
                            .any(|written| written == word)
                    })
                };
                if says("private") {
                    of.file.uri == from.uri
                } else if says("protected") {
                    same_package || as_super
                } else if says("public") {
                    true
                } else {
                    same_package
                }
            })
            .map(|(member, named)| Found {
                file: of.file,
                node: member,
                name: named,
                bindings: of.bindings.clone(),
            })
            .collect();
        if !declared.is_empty() {
            return declared;
        }
        // A record's components are its canonical constructor; a class
        // with none gets the default one — the declaration itself stands
        // for both, as it has the parameters each would take. jdtls lists
        // a record's `Edge()` beside its canonical one: its name stands
        // for that, as it has no parameters.
        let mut constructors = vec![Found {
            file: of.file,
            node: of.node,
            name: of.name,
            bindings: of.bindings.clone(),
        }];
        if of.node.kind == "record_declaration" {
            constructors.push(Found {
                file: of.file,
                node: of.name,
                name: of.name,
                bindings: of.bindings.clone(),
            });
        }
        constructors
    }

    pub fn supertype_of<'a>(&'a self, of: &Found<'a>) -> Option<Found<'a>> {
        self.supertypes(of).into_iter().next()
    }

    /// The parameters of a declaration as its language writes them, with
    /// the bindings of its receiver filled in.
    /// The types of a declaration's parameters, with the bindings of its
    /// receiver filled in: what tells one overload from another.
    pub fn parameter_types(&self, found: &Found<'_>) -> Vec<String> {
        parameters(found.node, &found.bindings)
            .into_iter()
            .map(|parameter| parameter.written)
            .collect()
    }

    /// A method's return type as written, with the bindings of its
    /// receiver filled in; `None` for a constructor.
    pub fn return_written(&self, found: &Found<'_>) -> Option<String> {
        if found.node.kind != "method_declaration" {
            return None;
        }
        let written = found.node.child("type").map(type_of_node)?;
        Some(substituted(written, &found.bindings).written())
    }

    pub fn parameters_written(&self, found: &Found<'_>) -> Vec<String> {
        let language = features(found.file.language);
        parameters(found.node, &found.bindings)
            .iter()
            .map(|parameter| language.parameter(parameter))
            .collect()
    }
}

/// What completion asks of the semantic layer.
impl Snapshot {
    /// A type and its supertypes, nearest first.
    pub fn with_supertypes<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let mut family = vec![Found {
            file: of.file,
            node: of.node,
            name: of.name,
            bindings: of.bindings.clone(),
        }];
        // Bounded, but past `Collection`'s depth: `ArrayList` alone has
        // nine types above it before `Iterable`.
        let mut at = 0;
        while at < family.len() && at < 64 {
            for supertype in self.supertypes(&family[at]) {
                let known = family.iter().any(|found| {
                    found.file.uri == supertype.file.uri && found.name.start == supertype.name.start
                });
                if !known {
                    family.push(supertype);
                }
            }
            at += 1;
        }
        family
    }

    /// The type a `switch` around `at` switches on.
    pub fn switched_type<'a>(&'a self, file: &'a FileView, at: Position) -> Option<Found<'a>> {
        self.switch_of(file, at)
    }

    /// The locals and parameters in scope at `at`, nearest first.
    pub fn names_in_scope(&self, file: &FileView, at: Position) -> Vec<String> {
        let mut names = Vec::new();
        for ancestor in path_to(&file.tree, at).iter().rev() {
            let mut here: Vec<(Position, String)> = locals_of(ancestor)
                .into_iter()
                .filter(|(_, named)| named.start <= at)
                .map(|(_, named)| (named.start, named.text.clone()))
                .collect();
            here.sort_by_key(|entry| std::cmp::Reverse(entry.0));
            for (_, name) in here {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
        }
        names
    }
}

/// The package a file declares.
pub fn package_of(snapshot: &Snapshot, file: &FileView) -> Option<String> {
    snapshot.package(file)
}

/// Whether a type name is one of Java's primitive types.
fn is_primitive(name: &str) -> bool {
    matches!(
        name,
        "int" | "long" | "short" | "byte" | "char" | "float" | "double" | "boolean"
    )
}

#[cfg(test)]
mod library_search_tests {
    use super::{decoded_unicode_escapes, labels_case, writes_word};

    #[test]
    fn a_library_integer_constant_is_decimal() {
        assert_eq!(
            super::decimal_integer("0x00000100", "int").as_deref(),
            Some("256")
        );
        assert_eq!(
            super::decimal_integer("0xFFFFFFFF", "int").as_deref(),
            Some("-1")
        );
        assert_eq!(
            super::decimal_integer("1_000L", "long").as_deref(),
            Some("1000")
        );
        assert_eq!(
            super::decimal_integer("-0b11", "int").as_deref(),
            Some("-3")
        );
        assert_eq!(super::decimal_integer("1 << 3", "int"), None);
    }

    #[test]
    fn a_unicode_escape_of_a_constant_is_the_character() {
        assert_eq!(decoded_unicode_escapes("'\\uFFFD'"), "'\u{fffd}'");
        assert_eq!(decoded_unicode_escapes("\"\\uuu0041b\""), "\"Ab\"");
        assert_eq!(
            decoded_unicode_escapes("\"\\uD83D\\uDE00\""),
            "\"\u{1F600}\""
        );
        // Escaped backslash, a lone surrogate, other escapes and plain text.
        assert_eq!(decoded_unicode_escapes("\"\\\\u0041\""), "\"\\\\u0041\"");
        assert_eq!(decoded_unicode_escapes("'\\uD83D'"), "'\\uD83D'");
        assert_eq!(decoded_unicode_escapes("'\\n' + 1"), "'\\n' + 1");
        assert_eq!(decoded_unicode_escapes("\"\\u00zz\""), "\"\\u00zz\"");
    }

    #[test]
    fn a_case_label_names_its_constant() {
        assert!(labels_case("switch (p) {\n  case RUNTIME:\n}", "RUNTIME"));
        assert!(!labels_case("switch (p) { case RUNTIME_ONLY: }", "RUNTIME"));
        assert!(!labels_case("String showcase RUNTIME;", "RUNTIME"));
        assert!(!labels_case("int caseRUNTIME;", "RUNTIME"));
    }

    #[test]
    fn a_word_is_written_whole() {
        assert!(writes_word(
            "import org.springframework.http.HttpStatus;",
            "HttpStatus"
        ));
        assert!(!writes_word("HttpStatusCode code;", "HttpStatus"));
    }
}

#[cfg(test)]
mod hover_type_arguments {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    fn hover(source: &str, line: u32, column: u32) -> String {
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Holder.java").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Java);
        let snapshot = indexer.snapshot();
        snapshot
            .hover_at(&uri, Position { line, column })
            .map(|hover| hover.signature)
            .unwrap_or_default()
    }

    /// jdtls writes `Box<Item>` for a `Box<Holder.Item>`.
    #[test]
    fn a_nested_type_argument_is_named_by_its_simple_name() {
        let source = "class Holder {\n  class Item {}\n  class Box<T> {}\n  void m() {\n    Box<Holder.Item> b = null;\n  }\n}\n";
        assert_eq!(hover(source, 4, 5), "Holder.Box<Item>");
    }

    #[test]
    fn a_constructor_hover_lists_what_it_throws() {
        let source = "class Holder {\n  Holder(int n) throws java.io.IOException, IllegalStateException {}\n  void m() throws Exception { new Holder(1); }\n}\n";
        assert_eq!(
            hover(source, 2, 38),
            "Holder.Holder(int n) throws java.io.IOException, IllegalStateException"
        );
    }

    #[test]
    fn a_qualified_bound_of_a_type_parameter_is_its_simple_name() {
        let source = "class Holder {\n  <T extends java.lang.Number & java.lang.Comparable<T>> T m(T t) { return t; }\n  void n() { m(1); }\n}\n";
        assert_eq!(
            hover(source, 1, 59),
            "<T extends Number & Comparable<T>> T Holder.m(T t)"
        );
    }

    /// Where a generic method is called, jdtls shows the type arguments the
    /// call binds in place of its type parameters, a primitive boxed.
    #[test]
    fn a_call_shows_the_type_arguments_it_binds() {
        let source = "class Holder {\n  <T extends java.lang.Number & java.lang.Comparable<T>> T m(T t) { return t; }\n  <T> T get(String key, Class<T> type) { return null; }\n  <T> java.util.List<T> one(T o) { return null; }\n  void n(String s) {\n    m(1);\n    get(s, String.class);\n    one(s);\n    this.<Integer>one(null);\n  }\n}\n";
        assert_eq!(hover(source, 5, 4), "<Integer> Integer Holder.m(Integer t)");
        assert_eq!(
            hover(source, 6, 5),
            "<String> String Holder.get(String key, Class<String> type)"
        );
        assert_eq!(
            hover(source, 7, 5),
            "<String> List<String> Holder.one(String o)"
        );
        assert_eq!(
            hover(source, 8, 20),
            "<Integer> List<Integer> Holder.one(Integer o)"
        );
    }

    /// A comment is read at the Java level of its project: below 18 a
    /// snippet is text.
    #[test]
    fn a_snippet_is_text_below_java_18() {
        let source = "class Holder {\n  /**\n   * Runs {@snippet :\n   * go();\n   * }\n   * @throws Error if bad\n   */\n  void run() throws Error {}\n}\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Holder.java").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Java);
        let snapshot = indexer.snapshot();
        let documentation = |level: Option<u32>| {
            snapshot
                .hover_at_with(&uri, Position { line: 7, column: 8 }, &|_| level)
                .and_then(|hover| hover.documentation)
                .unwrap_or_default()
        };
        assert!(
            documentation(Some(8)).starts_with("Runs {@snippet : go();"),
            "{}",
            documentation(Some(8))
        );
        assert!(
            documentation(Some(8)).contains("  * Error if bad\n  * **Error**"),
            "{}",
            documentation(Some(8))
        );
        assert!(!documentation(Some(18)).contains("{@snippet"));
        assert!(!documentation(None).contains("{@snippet"));
    }

    /// At its declaration a generic method shows its type parameters.
    #[test]
    fn the_declaration_shows_its_type_parameters() {
        let source = "class Holder {\n  <T> java.util.List<T> one(T o) { return null; }\n  void n(String s) {\n    one(s);\n  }\n}\n";
        assert_eq!(hover(source, 1, 25), "<T> List<T> Holder.one(T o)");
    }

    #[test]
    fn nested_arguments_and_wildcards_keep_their_form() {
        let source = "class Holder {\n  class Box<T, U> {}\n  void m() {\n    Box<Holder.Box<String, Integer>, ? extends Number> b = null;\n  }\n}\n";
        assert_eq!(
            hover(source, 3, 5),
            "Holder.Box<Box<String, Integer>, ? extends Number>"
        );
    }
}

#[cfg(test)]
mod definition_of_a_nested_enum_constant {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// `Syntax.html` names the enum constant, not the `html()` method of the
    /// class that imports `Syntax`.
    #[test]
    fn an_imported_nested_enum_constant_is_not_a_method_of_the_same_name() {
        let document = "package org.demo;\npublic class Document {\n  public static class OutputSettings {\n    public enum Syntax {html, xml}\n  }\n}\n";
        let attribute = "package org.demo;\nimport org.demo.Document.OutputSettings.Syntax;\npublic class Attribute {\n  public String html() { return \"\"; }\n  boolean m(Syntax syntax) {\n    return syntax == Syntax.html;\n  }\n}\n";
        let indexer = Indexer::new();
        let document_uri = Url::parse("file:///work/org/demo/Document.java").unwrap();
        let attribute_uri = Url::parse("file:///work/org/demo/Attribute.java").unwrap();
        indexer.open(document_uri.clone(), document.to_owned(), Language::Java);
        indexer.open(attribute_uri.clone(), attribute.to_owned(), Language::Java);
        let snapshot = indexer.snapshot();
        let found = snapshot
            .declaration_at(
                &attribute_uri,
                Position {
                    line: 5,
                    column: 29,
                },
            )
            .expect("a declaration");
        assert_eq!(found.file.uri, document_uri);
        assert_eq!(found.name.start.line, 3);
    }
}
