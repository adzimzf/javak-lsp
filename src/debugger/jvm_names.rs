//! Source position ⇄ JVM class name, from the parsed file alone.
//!
//! The debugger thinks in JVM binary class names (`com.example.Outer$Inner`,
//! `com.example.MainKt`); the editor thinks in files and lines. jdtls answers
//! both directions from the JDT Java model; here the answers come from the
//! file's tree: its package, its type declarations and their spans.

mod java;
mod kotlin;

use crate::language::Language;
use crate::parser::{Position, Syn, syntax};

/// What a language says about where a JVM entry point is.
trait EntryPoints {
    /// Whether a declaration outside any type is a `main` function, which the
    /// file's facade class holds.
    fn top_level_main(&self, node: &Syn) -> bool;
    /// The class the declarations outside any type compile into.
    fn facade_name(&self, file_name: &str, tree: &Syn) -> Option<String>;
    /// The `main` methods the member of a type's body holds.
    fn mains_in<'t>(&self, declaration: &'t Syn, member: &'t Syn) -> Vec<&'t Syn>;
}

fn entry_points(language: Language) -> &'static dyn EntryPoints {
    match language {
        Language::Java => &java::Java,
        Language::Kotlin => &kotlin::Kotlin,
    }
}

#[cfg(test)]
use kotlin::kotlin_facade_name;

/// Declarations that compile to a class of their own.
const TYPE_DECLARATIONS: &[&str] = &[
    "class_declaration",
    "interface_declaration",
    "enum_declaration",
    "record_declaration",
    "annotation_type_declaration",
];

/// A runnable entry point, in the shape of jdtls' `ResolutionItem`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MainClass {
    pub main_class: String,
    pub project_name: String,
    pub file_path: String,
}

/// The JVM class java-debug should install a breakpoint on `line`
/// (0-based) in; `None` where no class holds code there.
///
/// This is the *outermost* class at the line, not the innermost: java-debug
/// installs a breakpoint on `className` and every `className$*` class as they
/// load, and searches the nested types of loaded ones, so naming the
/// top-level class reaches nested classes, companion objects, anonymous
/// classes and lambdas without predicting the compiler's name for each.
pub(crate) fn breakpoint_class(
    language: Language,
    file_name: &str,
    text: &str,
    tree: &Syn,
    line: u32,
) -> Option<String> {
    let package = syntax(language).package(text);
    let outermost = tree
        .children
        .iter()
        .filter(|node| is_type_declaration(node))
        .find(|node| node.start.line <= line && line <= node.end.line);
    if let Some(declaration) = outermost {
        return Some(qualify(package.as_deref(), type_name(declaration)?));
    }
    // Top-level functions and properties live in the file facade; where none
    // do (Java: imports, blank lines between types) there is no code to stop on.
    let facade = entry_points(language).facade_name(file_name, tree)?;
    Some(qualify(package.as_deref(), &facade))
}

/// A `main` method the `java` launcher can start, and where its name is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MainMethod {
    /// The JVM binary name of the class to launch.
    pub class_name: String,
    pub name_start: Position,
    pub name_end: Position,
}

/// JVM binary names of every class in the file the `java` launcher can
/// start: one with a `static void main(String[])` (in Kotlin, a top-level
/// `fun main`, or a `@JvmStatic fun main` in an object or companion).
pub(crate) fn main_classes(
    language: Language,
    file_name: &str,
    text: &str,
    tree: &Syn,
) -> Vec<String> {
    let mut names: Vec<String> = main_methods(language, file_name, text, tree)
        .into_iter()
        .map(|method| method.class_name)
        .collect();
    names.sort();
    names.dedup();
    names
}

/// Every `main` method of the file the `java` launcher can start, in
/// source order.
pub(crate) fn main_methods(
    language: Language,
    file_name: &str,
    text: &str,
    tree: &Syn,
) -> Vec<MainMethod> {
    if !text.contains("main") {
        return Vec::new();
    }
    let package = syntax(language).package(text);
    let mut found: Vec<(String, &Syn)> = Vec::new();
    for node in &tree.children {
        if entry_points(language).top_level_main(node)
            && let Some(facade) = entry_points(language).facade_name(file_name, tree)
        {
            found.push((facade, node));
        }
        if is_type_declaration(node) {
            collect_main_methods(language, node, None, &mut found);
        }
    }
    found
        .into_iter()
        .filter_map(|(class_name, method)| {
            let name = method.child("name")?;
            Some(MainMethod {
                class_name: qualify(package.as_deref(), &class_name),
                name_start: name.start,
                name_end: name.end,
            })
        })
        .collect()
}

fn collect_main_methods<'t>(
    language: Language,
    declaration: &'t Syn,
    outer: Option<&str>,
    found: &mut Vec<(String, &'t Syn)>,
) {
    let Some(name) = type_name(declaration) else {
        return;
    };
    let binary = match outer {
        Some(outer) => format!("{outer}${name}"),
        None => name.to_owned(),
    };
    let Some(body) = declaration.child("body") else {
        return;
    };
    for member in &body.children {
        for main in entry_points(language).mains_in(declaration, member) {
            found.push((binary.clone(), main));
        }
        if is_type_declaration(member) {
            collect_main_methods(language, member, Some(&binary), found);
        }
    }
}

fn is_type_declaration(node: &Syn) -> bool {
    TYPE_DECLARATIONS.contains(&node.kind.as_str())
}

fn type_name(declaration: &Syn) -> Option<&str> {
    declaration.child("name").map(|name| name.text.as_str())
}

fn qualify(package: Option<&str>, name: &str) -> String {
    match package {
        Some(package) if !package.is_empty() => format!("{package}.{name}"),
        _ => name.to_owned(),
    }
}

/// What JDI reports a class's source as: `com/example/Main.kt`, the
/// package's directories and the `SourceFile` attribute.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourcePath {
    pub package: String,
    pub file_name: String,
}

impl SourcePath {
    pub(crate) fn parse(source_path: &str) -> Option<Self> {
        let normalized = source_path.replace('\\', "/");
        let (directories, file_name) = match normalized.rsplit_once('/') {
            Some((directories, file_name)) => (directories.to_owned(), file_name.to_owned()),
            None => (String::new(), normalized),
        };
        (!file_name.is_empty()).then(|| Self {
            package: directories.replace('/', "."),
            file_name,
        })
    }

    /// The file a class would be in if it was declared in a file of its
    /// top-level class's name: `com.example.Outer$Inner` → `com/example/Outer.<extension>`.
    pub(crate) fn of_class(class_name: &str, extension: &str) -> Self {
        let top_level = class_name.split('$').next().unwrap_or(class_name);
        let (package, simple) = top_level.rsplit_once('.').unwrap_or(("", top_level));
        Self {
            package: package.to_owned(),
            file_name: format!("{simple}.{extension}"),
        }
    }

    /// Whether a file at `path` declaring `package` is this source.
    pub(crate) fn matches(&self, path: &str, package: Option<&str>) -> bool {
        let file_name = path.rsplit(['/', '\\']).next().unwrap_or(path);
        file_name == self.file_name && package.unwrap_or("") == self.package
    }
}

#[cfg(test)]
#[path = "jvm_names_tests.rs"]
mod tests;
