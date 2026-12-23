//! A `when` expression on a sealed type that misses a branch:
//! `'when' expression must be exhaustive. Add the 'is X' branch or an 'else' branch.`
//!
//! The check reports only when exactly one class is missing, the only wording
//! of the Kotlin LSP that is known. When the check cannot be sure, it reports
//! nothing: a `when` used as a statement, a subject that is not `this` or a
//! parameter of the function, a nullable subject, a smart cast, a condition
//! that is not a subclass of the sealed type, or a source that did not parse.

use super::abstract_members::{has_error, text_after};
use crate::feature::Problem;
use crate::feature::semantic::{Bindings, FileView, Found, Snapshot, type_of_node};
use crate::parser::Syn;
use std::collections::HashMap;
use tower_lsp::lsp_types::Url;

/// The direct subclasses of each sealed type that was asked about, by the
/// place of its name: a file can have many `when`s on one type.
type Listed<'a> = HashMap<(&'a Url, u32, u32), Option<Vec<Found<'a>>>>;

pub(super) fn problems(snapshot: &Snapshot, file: &FileView) -> Vec<Problem> {
    let mut reported = Vec::new();
    let Some(file) = snapshot.file(&file.uri) else {
        return reported;
    };
    if file.text.contains("when") {
        let mut listed = Listed::new();
        visit(snapshot, file, &file.tree, &mut Vec::new(), &mut listed, &mut reported);
    }
    reported
}

fn visit<'a>(
    snapshot: &'a Snapshot,
    file: &'a FileView,
    node: &'a Syn,
    above: &mut Vec<&'a Syn>,
    listed: &mut Listed<'a>,
    reported: &mut Vec<Problem>,
) {
    if node.kind == "when_expression" {
        reported.extend(problem(snapshot, file, node, above, listed));
    }
    above.push(node);
    for child in &node.children {
        visit(snapshot, file, child, above, listed, reported);
    }
    above.pop();
}

/// The report for one `when`. `above` is the path from the root to it.
fn problem<'a>(
    snapshot: &'a Snapshot,
    file: &'a FileView,
    when: &'a Syn,
    above: &[&'a Syn],
    listed: &mut Listed<'a>,
) -> Option<Problem> {
    // Only a `when` whose value is used: no recorded answer shows what the
    // Kotlin LSP says of a statement.
    let used = matches!(
        above.last()?.kind.as_str(),
        "return_statement" | "variable_declarator" | "argument_list"
    );
    if !used || has_error(when) || above.iter().any(|node| node.kind == "ERROR") {
        return None;
    }
    let keyword = when.first("when")?;
    let sealed = subject_type(snapshot, file, when, above)?;
    let mut covered = Vec::new();
    let mut conditions = Vec::new();
    for entry in when.all("when_entry") {
        for part in entry.children.iter().take_while(|part| part.kind != "->") {
            match part.kind.as_str() {
                "," => {}
                _ if part.field.as_deref() == Some("condition") => conditions.push(part),
                // An `else` branch, or a part that is not understood.
                _ => return None,
            }
        }
    }
    let subclasses = listed
        .entry((&sealed.file.uri, sealed.name.start.line, sealed.name.start.column))
        .or_insert_with(|| subclasses(snapshot, &sealed))
        .as_ref()?;
    for condition in conditions {
        let named = match condition.kind.as_str() {
            "type_test" => {
                condition.first("is")?;
                type_of_node(condition.children.last()?).name
            }
            "identifier" | "field_access" => condition.text.clone(),
            _ => return None,
        };
        let found = snapshot.type_named(&named, file)?;
        // A value names an object. A class name alone does not cover it.
        if condition.kind != "type_test" && found.node.first("object").is_none() {
            return None;
        }
        subclasses.iter().find(|known| same(known, &found))?;
        covered.push(found);
    }
    let mut missing = subclasses
        .iter()
        .filter(|known| !covered.iter().any(|found| same(known, found)));
    let only = missing.next()?;
    if missing.next().is_some() || !is_plain_class(only.node) || is_below(snapshot, only, &covered) {
        return None;
    }
    Some(Problem {
        at: keyword.start,
        end: keyword.end,
        code: "NO_ELSE_IN_WHEN",
        message: format!(
            "'when' expression must be exhaustive. Add the 'is {}' branch or an 'else' branch.",
            only.name.text
        ),
        warning: false,
        unnecessary: false,
        data: None,
    })
}

/// The sealed type of the value that `when` looks at. It is `this`, or a
/// parameter of the function around the `when`. It is not nullable and no
/// other check or cast can make it narrower.
fn subject_type<'a>(
    snapshot: &'a Snapshot,
    file: &'a FileView,
    when: &'a Syn,
    above: &[&'a Syn],
) -> Option<Found<'a>> {
    let [open, subject, close] = when.first("when_subject")?.children.as_slice() else {
        return None;
    };
    if open.kind != "(" || close.kind != ")" {
        return None;
    }
    let written = match subject.kind.as_str() {
        "this" => this_type(above)?,
        "identifier" => parameter_type(&subject.text, above)?,
        _ => return None,
    };
    let (named, nullable) = match written {
        Written::Type(written) => (
            type_of_node(written).name,
            text_after(&file.text, written.end).starts_with('?'),
        ),
        Written::Class(name) => (name.text.clone(), false),
    };
    // The function or the property around the `when`, with all its checks.
    let scope = above.iter().find(|node| {
        matches!(node.kind.as_str(), "method_declaration" | "field_declaration")
    })?;
    let narrowed = scope.walk().into_iter().any(|node| {
        !std::ptr::eq(node, when)
            && match node.kind.as_str() {
                "is_expression" | "as_expression" => node
                    .children
                    .first()
                    .is_some_and(|left| left.text == subject.text),
                "when_expression" => {
                    node.first("when_subject").is_some_and(|other| {
                        other.children.iter().any(|part| part.text == subject.text)
                    }) && node.walk().iter().any(|part| part.kind == "type_test")
                        && !node.walk().iter().any(|part| std::ptr::eq(*part, when))
                }
                _ => false,
            }
    });
    let shadowed = above.iter().any(|node| {
        node.first("type_parameters").is_some_and(|list| {
            list.walk().iter().any(|part| part.text == named)
        })
    });
    if nullable || narrowed || shadowed || !snapshot.type_is_in_scope(&named, file) {
        return None;
    }
    let found = snapshot.type_named(&named, file)?;
    let sealed = !found.file.library
        && found.file.language == file.language
        && says(found.node, "sealed")
        && !says(found.node, "expect")
        && !says(found.node, "actual");
    sealed.then_some(found)
}

pub(super) enum Written<'a> {
    /// A type as the source writes it.
    Type(&'a Syn),
    /// The name of the class that `this` is in.
    Class(&'a Syn),
}

/// The type of `this`: the receiver of an extension, or the class around.
/// A lambda can give `this` another type, so it is not judged.
fn this_type<'a>(above: &[&'a Syn]) -> Option<Written<'a>> {
    for node in above.iter().rev() {
        match node.kind.as_str() {
            "lambda_literal" | "anonymous_function" | "object_literal" | "companion_object" => {
                return None;
            }
            "method_declaration" | "field_declaration" => {
                if let Some(receiver) = node.child("receiver") {
                    return Some(Written::Type(receiver));
                }
            }
            "class_declaration" | "interface_declaration" | "enum_declaration" => {
                return node.child("name").map(Written::Class);
            }
            _ => {}
        }
    }
    None
}

/// The written type of the parameter `name` of the nearest function, when
/// nothing else in that function declares the same name.
pub(super) fn parameter_type<'a>(name: &str, above: &[&'a Syn]) -> Option<Written<'a>> {
    let function = above
        .iter()
        .rev()
        .find(|node| node.kind == "method_declaration")?;
    let declared = function
        .walk()
        .into_iter()
        .filter(|node| {
            matches!(
                node.kind.as_str(),
                "formal_parameter" | "variable_declarator" | "variable_declaration" | "parameter"
            ) && node
                .children
                .iter()
                .any(|part| part.kind == "identifier" && part.text == name)
        })
        .count();
    let parameter = function
        .child("parameters")?
        .all("formal_parameter")
        .find(|parameter| parameter.child("name").is_some_and(|own| own.text == name))?;
    (declared == 1).then(|| parameter.child("type").map(Written::Type))?
}

/// The direct subclasses of `sealed`. Kotlin lets them be only in its
/// package. `None` when a file of the package that writes its name did not
/// parse, or a companion object there has a supertype: then the list can be short.
fn subclasses<'a>(snapshot: &'a Snapshot, sealed: &Found<'a>) -> Option<Vec<Found<'a>>> {
    let package = snapshot.package(sealed.file);
    let mut found = Vec::new();
    for file in &snapshot.files {
        // A subclass writes the name of the sealed type. The text is much
        // faster to search than the tree.
        if file.library
            || file.language != sealed.file.language
            || !file.text.contains(&sealed.name.text)
            || snapshot.package(file) != package
        {
            continue;
        }
        if has_error(&file.tree) {
            return None;
        }
        for node in file.tree.walk() {
            let Some(list) = node.first("super_interfaces") else {
                continue;
            };
            if node.kind == "companion_object" {
                return None;
            }
            let Some(name) = node.child("name") else {
                continue;
            };
            if !list.text.contains(&sealed.name.text) {
                continue;
            }
            let class = Found {
                file,
                node,
                name,
                bindings: Bindings::new(),
            };
            if snapshot.supertypes(&class).iter().any(|above| same(above, sealed)) {
                found.push(class);
            }
        }
    }
    Some(found)
}

fn same(one: &Found<'_>, other: &Found<'_>) -> bool {
    one.file.uri == other.file.uri && one.name.start == other.name.start
}

/// Whether a type above `class` is one of `covered`: then `class` is covered.
fn is_below(snapshot: &Snapshot, class: &Found<'_>, covered: &[Found<'_>]) -> bool {
    let mut queue = snapshot.supertypes(class);
    let mut at = 0;
    while at < queue.len() && at < 32 {
        if covered.iter().any(|found| same(found, &queue[at])) {
            return true;
        }
        let next = snapshot.supertypes(&queue[at]);
        queue.extend(next);
        at += 1;
    }
    false
}

/// A class with no type parameters that is not an object, abstract or sealed.
fn is_plain_class(node: &Syn) -> bool {
    node.kind == "class_declaration"
        && node.first("class").is_some()
        && node.first("type_parameters").is_none()
        && !says(node, "sealed")
        && !says(node, "abstract")
}

fn says(declaration: &Syn, word: &str) -> bool {
    declaration.first("modifiers").is_some_and(|modifiers| {
        modifiers.text.split_whitespace().any(|own| own == word)
    })
}

#[cfg(test)]
#[path = "when_exhaustive_tests.rs"]
mod tests;
