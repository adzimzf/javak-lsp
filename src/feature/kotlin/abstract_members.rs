//! A Kotlin class that does not implement an abstract member:
//! `Class 'X' is not abstract and does not implement abstract member:`.
//!
//! The check judges a class only when all the types above it are Kotlin
//! sources of the workspace. It reports only when one member is missing and
//! the Kotlin LSP's wording of that member is known. When the check cannot be
//! sure, it reports nothing.

use crate::feature::Problem;
use crate::feature::semantic::{Bindings, FileView, Found, Snapshot, members_of, type_of_node};
use crate::parser::Syn;

pub(super) fn problems(snapshot: &Snapshot, file: &FileView) -> Vec<Problem> {
    let Some(file) = snapshot.file(&file.uri) else {
        return Vec::new();
    };
    file.tree
        .walk()
        .into_iter()
        .filter_map(|class| {
            // An interface and an object have no `class` keyword here. A
            // class with a modifier is not judged: no recorded answer shows
            // where its range starts.
            if class.kind != "class_declaration" || class.first("modifiers").is_some() {
                return None;
            }
            let keyword = class.first("class")?;
            let name = class.child("name")?;
            class.first("super_interfaces")?;
            let found = Found {
                file,
                node: class,
                name,
                bindings: Bindings::new(),
            };
            let member = missing_member(snapshot, found)?;
            Some(Problem {
                at: keyword.start,
                end: name.end,
                code: "ABSTRACT_MEMBER_NOT_IMPLEMENTED",
                message: format!(
                    "Class '{}' is not abstract and does not implement abstract member:\n{member}",
                    name.text
                ),
                warning: false,
                unnecessary: false,
                data: None,
            })
        })
        .collect()
}

/// A function or a property, by name and number of parameters.
#[derive(PartialEq, Eq)]
struct Key<'a> {
    name: &'a str,
    parameters: Option<usize>,
}

/// The one abstract member that `class` does not implement, as the message
/// writes it. `None` when no member or more than one member is missing, or
/// when the class cannot be judged.
fn missing_member<'a>(snapshot: &'a Snapshot, class: Found<'a>) -> Option<String> {
    let family = family(snapshot, class)?;
    let mut implemented: Vec<Key> = Vec::new();
    let mut required: Vec<(Key, &Found, &Syn)> = Vec::new();
    for owner in &family {
        let interface = owner.node.kind == "interface_declaration";
        for (member, name) in members(owner.node) {
            let key = Key {
                name: &name.text,
                parameters: (member.kind == "method_declaration").then(|| arity(member)),
            };
            if is_abstract(owner.file, interface, member) {
                required.push((key, owner, member));
            } else {
                implemented.push(key);
            }
        }
    }
    // Every class gets these three from `Any`.
    required.retain(|(key, ..)| {
        !matches!(key.name, "equals" | "hashCode" | "toString") && !implemented.contains(key)
    });
    let (first, owner, member) = required.first()?;
    if required.iter().any(|(key, ..)| key != first) {
        return None;
    }
    // A type argument loses its `?` or its `*` when it is read. Do not
    // write a type that can be wrong.
    let exact = !family.iter().any(|found| {
        found
            .node
            .first("super_interfaces")
            .is_some_and(|list| list.text.contains(['?', '*']))
    });
    signature(owner, member, exact)
}

/// The class and all the types above it. `None` when one of them is not a
/// Kotlin source of the workspace, or did not parse fully.
fn family<'a>(snapshot: &'a Snapshot, class: Found<'a>) -> Option<Vec<Found<'a>>> {
    let language = class.file.language;
    let mut family = vec![class];
    let mut at = 0;
    while at < family.len() {
        let member = &family[at];
        if member.file.library || member.file.language != language || has_error(member.node) {
            return None;
        }
        for supertype in resolved_supertypes(snapshot, member)? {
            let known = family.iter().any(|found| {
                found.file.uri == supertype.file.uri && found.name.start == supertype.name.start
            });
            if !known {
                family.push(supertype);
            }
        }
        if family.len() > 32 {
            return None;
        }
        at += 1;
    }
    Some(family)
}

pub(super) fn has_error(node: &Syn) -> bool {
    node.kind == "ERROR" || node.children.iter().any(has_error)
}

/// The types that `of` names as its supertypes. `None` when one of them does
/// not resolve.
fn resolved_supertypes<'a>(snapshot: &'a Snapshot, of: &Found<'a>) -> Option<Vec<Found<'a>>> {
    let Some(list) = of.node.first("super_interfaces") else {
        return Some(Vec::new());
    };
    // `: List<T> by items` implements the members by delegation. A function
    // type has no declaration to read.
    if list.text.split_whitespace().any(|word| word == "by") || list.text.contains("->") {
        return None;
    }
    let mut written = 0;
    for named in list
        .children
        .iter()
        .filter(|child| child.kind.ends_with("type_identifier") || child.kind == "generic_type")
    {
        if !snapshot.type_is_in_scope(&type_of_node(named).name, of.file) {
            return None;
        }
        written += 1;
    }
    let found = snapshot.supertypes(of);
    (found.len() == written).then_some(found)
}

/// The members of a type. A parameter of the primary constructor is a member
/// only when it has `val` or `var`.
fn members(declaration: &Syn) -> Vec<(&Syn, &Syn)> {
    let mut members = members_of(declaration);
    members.retain(|(member, _)| {
        member.kind != "formal_parameter"
            || member.first("val").is_some()
            || member.first("var").is_some()
    });
    members
}

fn arity(method: &Syn) -> usize {
    method.child("parameters").map_or(0, |parameters| {
        parameters
            .children
            .iter()
            .filter(|child| matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter"))
            .count()
    })
}

/// Whether a subclass must implement this member: the member says
/// `abstract`, or it is in an interface and has no body.
fn is_abstract(file: &FileView, interface: bool, member: &Syn) -> bool {
    let says_abstract = member.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .text
            .split_whitespace()
            .any(|word| word == "abstract")
    });
    if says_abstract {
        return true;
    }
    if !interface {
        return false;
    }
    match member.kind.as_str() {
        "method_declaration" => member.child("body").is_none(),
        "field_declaration" => {
            let has_value = member
                .children
                .iter()
                .any(|child| child.child("value").is_some() || child.kind == "getter");
            // A getter on the next line can be outside the property's node.
            let after = text_after(&file.text, member.end).trim_start();
            !has_value
                && !after.starts_with("get(")
                && !after.starts_with("set(")
                && !member.text.split_whitespace().any(|word| word == "by")
        }
        _ => false,
    }
}

/// The text of the file from `at` on.
pub(super) fn text_after(text: &str, at: crate::parser::Position) -> &str {
    let mut line_start = 0;
    for _ in 0..at.line {
        line_start += text[line_start..].find('\n').map_or(0, |end| end + 1);
    }
    let mut column = 0;
    for (offset, character) in text[line_start..].char_indices() {
        if column >= at.column {
            return &text[line_start + offset..];
        }
        column += character.len_utf16() as u32;
    }
    ""
}

/// `fun all(): List<V>`, with the type arguments that the class gives to the
/// interface. Only for an interface function with no modifier and with all
/// its types written: no recorded answer shows how other members are written.
/// When `exact` is false, a function that needs a type argument gives `None`.
fn signature(owner: &Found<'_>, method: &Syn, exact: bool) -> Option<String> {
    if owner.node.kind != "interface_declaration"
        || method.kind != "method_declaration"
        || method.first("modifiers").is_some()
        || method.child("type_parameters").is_some()
        || method.child("receiver").is_some()
        || method.text.contains(['=', '@', '/', '{'])
        || method.text.contains("->")
    {
        return None;
    }
    let name = &method.child("name")?.text;
    let list = method.child("parameters")?;
    let mut parameters = Vec::new();
    for parameter in &list.children {
        match parameter.kind.as_str() {
            "formal_parameter" => {
                parameters.push(filled(&parameter.text, &owner.bindings, exact)?);
            }
            "(" | ")" | "," => {}
            _ => return None,
        }
    }
    let after = method.text.split_once(list.text.as_str())?.1;
    let returned = after.trim().strip_prefix(':')?.trim();
    if returned == "Unit" {
        return None;
    }
    Some(format!(
        "fun {name}({}): {}",
        parameters.join(", "),
        filled(returned, &owner.bindings, exact)?
    ))
}

/// `written` on one line, with each type parameter replaced by the type that
/// the class gives to it.
fn filled(written: &str, bindings: &Bindings, exact: bool) -> Option<String> {
    let written = written.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = String::new();
    let mut word = String::new();
    for character in written.chars().chain(std::iter::once('\0')) {
        if character.is_alphanumeric() || character == '_' {
            word.push(character);
            continue;
        }
        // A word before `:` is a parameter's name, not a type.
        match bindings.get(&word).filter(|_| character != ':') {
            Some(given) => {
                let given = given.written();
                if given != word && !exact {
                    return None;
                }
                text.push_str(&given);
            }
            None => text.push_str(&word),
        }
        word.clear();
        if character != '\0' {
            text.push(character);
        }
    }
    Some(text)
}

#[cfg(test)]
#[path = "abstract_members_tests.rs"]
mod tests;
