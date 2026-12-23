//! What the Kotlin LSP offers for a name typed with no receiver in front of
//! it (`PEEKED_END|`). Only part of the scope is read: the members of the
//! classes around the cursor and of their companion objects, private ones
//! too, since the cursor is inside the class. Locals, imports, top-level
//! declarations and keywords are not listed here.

use super::completion::{Item, match_tier, render};
use super::hover::Snippet;
use super::inference;
use crate::feature::completion::typed_prefix;
use crate::feature::semantic::{
    Bindings, FileView, Found, Snapshot, is_type_declaration, members_of, path_to,
};
use crate::parser::{Position, Syn};

/// The items for the name typed at `at`, best match first, then the
/// nearest class first, each class in the order it declares them. `None`
/// when nothing is typed, when a receiver is in front of the name, or when
/// no member matches: the caller then answers as before.
pub fn items(snapshot: &Snapshot, file: &FileView, at: Position) -> Option<Vec<Item>> {
    let prefix = typed_prefix(&file.text, at);
    if prefix.is_empty() || has_receiver(&file.text, at, &prefix) {
        return None;
    }
    let lines: Vec<&str> = file.text.lines().collect();
    let written = inference::written(&Bindings::new());
    let mut ranked: Vec<(u8, Item)> = Vec::new();
    let path = path_to(&file.tree, at);
    for class in path.iter().rev().filter(|node| is_type_declaration(node)) {
        let mut members = members_of(class);
        for companion in companions(class) {
            members.extend(members_of(companion));
        }
        for (member, name) in members {
            if !matches!(member.kind.as_str(), "field_declaration" | "method_declaration") {
                continue;
            }
            let Some(tier) = match_tier(&name.text, &prefix) else {
                continue;
            };
            let Some(snippet) = Snippet::of(&lines, member) else {
                continue;
            };
            let Some(declaration) = snippet.declaration(name.start) else {
                continue;
            };
            let found = Found {
                file,
                node: member,
                name,
                bindings: Bindings::new(),
            };
            if let Some(item) = render(snapshot, &found, &declaration, &written, false) {
                ranked.push((tier, item));
            }
        }
    }
    ranked.extend(other_language_types(snapshot, file, &prefix));
    if ranked.is_empty() {
        return None;
    }
    // A stable sort keeps the class order inside one tier.
    ranked.sort_by_key(|(tier, _)| *tier);
    Some(ranked.into_iter().map(|(_, item)| item).collect())
}

/// The top-level types of the project's files in the other language whose
/// name matches `prefix`, as the Kotlin LSP lists a Java class: its package
/// beside the name, and no kind. Types of the library are not listed.
fn other_language_types(
    snapshot: &Snapshot,
    file: &FileView,
    prefix: &str,
) -> Vec<(u8, Item)> {
    let mut types: Vec<(u8, Item)> = Vec::new();
    for other in snapshot
        .project_files()
        .filter(|other| !other.library && other.language != file.language)
    {
        let package = snapshot.package(other).unwrap_or_default();
        for declaration in other.tree.children.iter().filter(|node| is_type_declaration(node)) {
            let Some(name) = declaration.child("name") else {
                continue;
            };
            let Some(tier) = match_tier(&name.text, prefix) else {
                continue;
            };
            types.push((
                tier,
                Item {
                    label: name.text.clone(),
                    detail: if package.is_empty() {
                        String::new()
                    } else {
                        format!(" ({package})")
                    },
                    description: String::new(),
                    kind: None,
                    declaration: Some((other.uri.clone(), name.start)),
                    documented: false,
                },
            ));
        }
    }
    types.sort_by(|(left_tier, left), (right_tier, right)| {
        (left_tier, &left.label).cmp(&(right_tier, &right.label))
    });
    types
}

/// The companion objects a class declares.
fn companions(class: &Syn) -> impl Iterator<Item = &Syn> {
    class
        .child("body")
        .into_iter()
        .flat_map(|body| &body.children)
        .filter(|child| child.kind == "companion_object")
}

/// Whether a `.` or a `::` stands in front of the name typed at `at`.
fn has_receiver(text: &str, at: Position, prefix: &str) -> bool {
    let Some(line) = text.lines().nth(at.line as usize) else {
        return false;
    };
    let units: Vec<u16> = line.encode_utf16().collect();
    let end = (at.column as usize).min(units.len());
    let before = String::from_utf16_lossy(&units[..end]);
    let before = before.strip_suffix(prefix).unwrap_or(&before).trim_end();
    before.ends_with('.') || before.ends_with("::")
}
