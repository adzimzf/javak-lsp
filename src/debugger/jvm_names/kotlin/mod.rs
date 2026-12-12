//! How Kotlin declares an entry point.

use super::EntryPoints;
use crate::parser::Syn;

pub(super) struct Kotlin;

impl EntryPoints for Kotlin {
    fn top_level_main(&self, node: &Syn) -> bool {
        is_kotlin_main(node, false)
    }

    fn facade_name(&self, file_name: &str, tree: &Syn) -> Option<String> {
        Some(kotlin_facade_name(file_name, tree))
    }

    fn mains_in<'t>(&self, declaration: &'t Syn, member: &'t Syn) -> Vec<&'t Syn> {
        if is_kotlin_object(declaration) && is_kotlin_main(member, true) {
            return vec![member];
        }
        // A companion's `@JvmStatic main` is also a static method of the
        // class that holds the companion.
        if member.kind == "companion_object" {
            return member
                .first("class_body")
                .into_iter()
                .flat_map(|body| body.children.iter())
                .filter(|node| is_kotlin_main(node, true))
                .collect();
        }
        Vec::new()
    }
}

/// Kotlin `fun main()` / `fun main(args: Array<String>)`; inside an object
/// only with `@JvmStatic`.
fn is_kotlin_main(member: &Syn, needs_jvm_static: bool) -> bool {
    if member.kind != "method_declaration"
        || member.child("name").is_none_or(|name| name.text != "main")
    {
        return false;
    }
    if needs_jvm_static {
        let annotated = member.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .walk()
                .iter()
                .any(|node| node.kind == "type_identifier" && node.text == "JvmStatic")
        });
        if !annotated {
            return false;
        }
    }
    let parameters: Vec<&Syn> = member
        .child("parameters")
        .map(|list| {
            list.children
                .iter()
                .filter(|node| node.kind == "formal_parameter")
                .collect()
        })
        .unwrap_or_default();
    match parameters.as_slice() {
        [] => !needs_jvm_static,
        [parameter] => {
            let written = parameter
                .child("type")
                .map_or("", |written| written.text.as_str());
            let compact: String = written.chars().filter(|c| !c.is_whitespace()).collect();
            let is_vararg = parameter.text.trim_start().starts_with("vararg");
            compact == "Array<String>"
                || compact == "Array<outString>"
                || (is_vararg && compact == "String")
        }
        _ => false,
    }
}

fn is_kotlin_object(declaration: &Syn) -> bool {
    declaration.first("object").is_some()
}

/// The class Kotlin compiles a file's top-level declarations into:
/// `@file:JvmName("Name")`'s, else the file name's stem capitalized with
/// `Kt` after it (`main.kt` → `MainKt`).
pub(super) fn kotlin_facade_name(file_name: &str, tree: &Syn) -> String {
    let jvm_name = tree
        .children
        .iter()
        .filter(|node| node.kind == "file_annotation")
        .filter(|node| node.text.contains("JvmName"))
        .find_map(|node| {
            node.walk()
                .into_iter()
                .find(|inner| inner.kind == "string_content")
        })
        .map(|content| content.text.clone());
    if let Some(name) = jvm_name {
        return name;
    }
    let stem = file_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(file_name)
        .trim_end_matches(".kts")
        .trim_end_matches(".kt");
    let identifier: String = stem
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut characters = identifier.chars();
    let capitalized = match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => String::new(),
    };
    format!("{capitalized}Kt")
}
