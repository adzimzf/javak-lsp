//! What a name means: the layer between the parser's trees and the
//! requests. It reads `Syn` trees only, so it holds for any parser that
//! names its nodes the way the Java grammar does.

mod annotations;
mod branch_value;
mod branches;
mod callable_refs;
mod call_results;
mod calls;
mod checks;
mod compound_assign;
mod constructor_arguments;
use constructor_arguments::is_argument;
mod contracts;
mod declarations;
mod definition;
mod destructuring;
mod enclosing;
mod enum_entries;
mod expressions;
mod extensions;
mod function_types;
mod hover;
mod inference_guard;
mod linker;
mod lambda_overloads;
mod lambda_types;
mod lookup;
mod member_extensions;
mod modern;
mod overrides;
mod patterns;
mod poly_arguments;
mod problems;
mod resolve;
mod return_types;
pub mod rules;
mod shadowing;
mod signature;
mod subtypes;
mod tokens;
mod typecheck;
mod type_parameters;
mod typerules;
mod uninferred;
mod uses;
mod value_fields;

pub use tokens::{MODIFIERS as TOKEN_MODIFIERS, TYPES as TOKEN_TYPES, Token as SemanticToken};
pub mod compiler;

pub use self::checks::java_type_of_kotlin;
pub use self::compound_assign::{INT_PLUS, NoApplicable};
pub use self::declarations::*;
pub use self::definition::*;
pub use self::extensions::{ExtensionCandidate, TypeAlias, mark_platform, mark_platform_arguments, same_module};
pub use self::function_types::{function_signature, receiver_function, without_parameter_names};
pub use self::hover::*;
use self::linker::*;
pub use self::overrides::ComponentRename;
use self::overrides::*;
pub use self::problems::{CallProblem, ReportedCall};
pub use self::return_types::ValueMismatch;
pub use self::shadowing::ShadowedImplicitParameter;
pub use self::signature::*;
pub use self::subtypes::*;
pub(crate) use self::uses::across_cores;
use self::uses::*;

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
    /// Whether a name is a package of the libraries, asked of every
    /// wildcard import of a file a type is written from.
    library_packages: elsa::sync::FrozenMap<String, Box<bool>>,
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
#[derive(Clone, Debug, Default)]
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
    /// Whether Kotlin writes `?` after it (`String?`). Two types that
    /// differ only in this are equal: Java has no such mark, and what
    /// matches by name must keep matching.
    pub nullable: bool,
    /// Whether the type comes from a Java signature, so Kotlin writes it as
    /// a platform type (`Entry<String, Holder>` is `(Mutable)Map.(Mutable)Entry<String!, Holder!>!`).
    /// Like `nullable`, it is not part of what two types are equal by.
    pub platform: bool,
    /// The declared type a smart cast keeps beside the type it narrows to,
    /// when that is no subtype of it: `Left<A> & Either<L, R>`. Like
    /// `nullable`, it is not part of what two types are equal by.
    pub also: Option<Box<Type>>,
}

impl PartialEq for Type {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name
            && self.arguments == other.arguments
            && self.dimensions == other.dimensions
            && self.wildcard == other.wildcard
            && self.qualifier == other.qualifier
    }
}

impl Eq for Type {}

impl Type {
    pub(crate) fn named(name: &str) -> Self {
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

#[cfg(test)]
#[path = "semantic/semantic_tests.rs"]
mod tests;
