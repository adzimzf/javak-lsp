//! The documentation a completion item gets when an editor resolves it.

use tower_lsp::lsp_types::Url;

use super::hover::Snippet;
use super::{java_hover, kdoc};
use crate::feature::features;
use crate::feature::semantic::{Bindings, FileView, Found, Snapshot};
use crate::parser::{Position, Syn};

/// The place of the `invoke` of a function type, which no source file holds.
pub(super) const BUILTIN_INVOKE: &str = "kotlin-builtin:///kotlin/jvm/functions/Function.kt";

/// The KDoc of the declaration whose name is at `at` of the file at `uri`,
/// as Markdown.
pub fn documentation(snapshot: &Snapshot, uri: &Url, at: Position) -> Option<String> {
    if uri.as_str() == BUILTIN_INVOKE {
        // `Function0.invoke` .. `FunctionN.invoke` of the Kotlin built-ins;
        // `at.line` is the number of parameters.
        return Some(
            match at.line {
                0 => "Invokes the function.",
                1 => "Invokes the function with the specified argument.",
                _ => "Invokes the function with the specified arguments.",
            }
            .to_owned(),
        );
    }
    let file = snapshot
        .file(uri)
        .or_else(|| snapshot.read_library_at(uri))?;
    let found = declaration_named_at(snapshot, file, at)?;
    // A Java method listed for a Kotlin file: where it is from, its header.
    if !features(file.language).has_top_level_functions() {
        return java_hover::completion_markup(snapshot, &found);
    }
    // A property of the constructor is told of by the class's `@param`.
    if found.node.kind == "formal_parameter" {
        return super::hover::hover_parts(snapshot, &found).and_then(|(_, text)| text);
    }
    let found = super::twin::documented(snapshot, &found).unwrap_or(found);
    let lines: Vec<&str> = found.file.text.lines().collect();
    let snippet = Snippet::of(&lines, found.node)?;
    let declaration = snippet.declaration(found.name.start)?;
    let comment = declaration.comment()?;
    Some(kdoc::markdown(
        snapshot,
        &found,
        &declaration,
        &comment.text,
    ))
    .filter(|text| !text.is_empty())
}

/// The declaration of the lowered tree whose name starts at `at`.
fn declaration_named_at<'a>(
    snapshot: &Snapshot,
    file: &'a FileView,
    at: Position,
) -> Option<Found<'a>> {
    let _ = snapshot;
    fn descend<'a>(file: &'a FileView, node: &'a Syn, at: Position) -> Option<Found<'a>> {
        for child in &node.children {
            if child.start > at || child.end < at {
                continue;
            }
            let name = match child.kind.as_str() {
                "method_declaration" => child.child("name"),
                "field_declaration" => child
                    .all("variable_declarator")
                    .find_map(|declarator| declarator.child("name")),
                "enum_constant" => child.child("name"),
                "formal_parameter" => child.child("name"),
                kind if java_hover::is_type_declaration(kind) => child.child("name"),
                _ => None,
            };
            if let Some(name) = name.filter(|name| name.start == at) {
                return Some(Found {
                    file,
                    node: child,
                    name,
                    bindings: Bindings::new(),
                });
            }
            if let Some(found) = descend(file, child, at) {
                return Some(found);
            }
        }
        None
    }
    descend(file, &file.tree, at)
}
