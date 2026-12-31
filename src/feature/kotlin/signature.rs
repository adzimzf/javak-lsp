//! A Kotlin declaration as the Kotlin LSP's signature help writes it: each
//! parameter as declared (`name: Type = value`), the return type, and the
//! receiver of an extension in front of its name. The parts are the ones
//! hover writes (see `hover.rs`), so the two agree.

use super::hover::{
    Declaration, declaration_at, modifier_words, parameter, receiver_type, returned_type,
    with_outer_types,
};
use super::kdoc;
use crate::feature::ForeignSignature;
use crate::feature::semantic::{Bindings, Found, Snapshot, Type};
use crate::language::Language;
use crate::parser::Syn;
use crate::parser::kotlin::raw_tree;

/// The signature of `found`, a Kotlin function or class. `None` for a
/// declaration of another language, and for a constructor that is not the
/// class's own (a secondary constructor keeps its old label).
pub(super) fn signature(
    snapshot: &Snapshot,
    found: &Found<'_>,
    bound: &Bindings,
) -> Option<ForeignSignature> {
    if found.file.language != Language::Kotlin {
        return None;
    }
    let raw = raw_tree(&found.file.text)?;
    let declaration = declaration_at(&raw, found.name.start)?;
    let node = declaration.node;
    let (parameters, returns) = match node.kind.as_str() {
        "function_declaration" => {
            let parameters = node
                .first("function_value_parameters")
                .map(|list| function_parameter_texts(snapshot, found, &declaration, list, bound))
                .unwrap_or_default();
            let returns = function_returns(snapshot, found, &declaration)
                .map(|written| substitute(&written, bound));
            (parameters, returns)
        }
        // A class's primary constructor, which has no return type.
        "class_declaration" => {
            let parameters = node
                .first("primary_constructor")
                .and_then(|constructor| constructor.first("class_parameters"))
                .map(|list| class_parameter_texts(snapshot, found, &declaration, list, bound))
                .unwrap_or_default();
            (parameters, None)
        }
        _ => return None,
    };
    // The KDoc of the declaration, as hover writes it. A class's KDoc is
    // the documentation of its primary constructor too.
    let documentation = declaration
        .comment()
        .map(|comment| kdoc::markdown(snapshot, found, &declaration, &comment.text))
        .filter(|text| !text.is_empty());
    Some(ForeignSignature {
        parameters,
        returns,
        documentation,
    })
}

/// The name a label of `found` starts with where it differs from the plain
/// name: an extension function is `Receiver.name`. `None` for a declaration
/// of another language and for a plain declaration.
pub(super) fn label_name(snapshot: &Snapshot, found: &Found<'_>) -> Option<String> {
    if found.file.language != Language::Kotlin {
        return None;
    }
    let raw = raw_tree(&found.file.text)?;
    let declaration = declaration_at(&raw, found.name.start)?;
    if declaration.node.kind != "function_declaration" {
        return None;
    }
    let receiver = receiver_type(snapshot, found, &declaration)?;
    Some(format!("{receiver}.{}", found.name.text))
}

/// Each parameter of a function as its label writes it: its modifiers
/// (`vararg`), its name and its declared type, then ` = value` as the source
/// writes the default. The `=` and the value are siblings in the list.
fn function_parameter_texts(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    list: &Syn,
    bound: &Bindings,
) -> Vec<String> {
    let children = &list.children;
    let mut texts = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    for (index, child) in children.iter().enumerate() {
        match child.kind.as_str() {
            "parameter_modifiers" => modifier_words(child, &mut pending),
            "parameter" => {
                let head = bind_parameter(
                    with_outer_types(snapshot, found, declaration, &parameter(child, &pending)),
                    bound,
                );
                pending.clear();
                let value = children
                    .get(index + 1)
                    .filter(|next| next.kind == "=")
                    .and_then(|_| children.get(index + 2));
                texts.push(append_default(head, value));
            }
            _ => {}
        }
    }
    texts
}

/// The primary constructor's parameters: the same as a function's, without
/// the `val` or `var` that makes a property of them. The `=` and the value
/// of a default are inside the `class_parameter` node.
fn class_parameter_texts(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    list: &Syn,
    bound: &Bindings,
) -> Vec<String> {
    list.all("class_parameter")
        .map(|node| {
            let mut words = Vec::new();
            if let Some(modifiers) = node.first("modifiers") {
                modifier_words(modifiers, &mut words);
            }
            let head = bind_parameter(
                with_outer_types(snapshot, found, declaration, &parameter(node, &words)),
                bound,
            );
            let value = node
                .children
                .iter()
                .position(|child| child.kind == "=")
                .and_then(|at| node.children.get(at + 1));
            append_default(head, value)
        })
        .collect()
}

/// `head` (`name: Type`) with the bound type parameters of its type put in
/// place of them. The name before the `:` is left as it is.
fn bind_parameter(head: String, bound: &Bindings) -> String {
    match head.split_once(':') {
        Some((name, written)) => format!("{name}:{}", substitute(written, bound)),
        None => head,
    }
}

/// `text` with each whole identifier that `bound` binds replaced by the type
/// bound to it: `Box<V>` with `V` bound to `String?` is `Box<String?>`. A
/// name after a `.` is not a type parameter, so it is kept. A `?` written
/// after the parameter (`V?`) is kept once.
fn substitute(text: &str, bound: &Bindings) -> String {
    if bound.is_empty() {
        return text.to_owned();
    }
    let characters: Vec<char> = text.chars().collect();
    let mut result = String::new();
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if !(character.is_alphabetic() || character == '_') {
            result.push(character);
            index += 1;
            continue;
        }
        let start = index;
        while index < characters.len()
            && (characters[index].is_alphanumeric() || characters[index] == '_')
        {
            index += 1;
        }
        let word: String = characters[start..index].iter().collect();
        let qualified = start
            .checked_sub(1)
            .is_some_and(|before| characters[before] == '.');
        match bound.get(&word) {
            Some(ty) if !qualified => {
                let marked = index < characters.len() && characters[index] == '?';
                if marked {
                    index += 1;
                }
                let rendered = written_with_nullability(ty);
                result.push_str(&rendered);
                if marked && !ty.nullable {
                    result.push('?');
                }
            }
            _ => result.push_str(&word),
        }
    }
    result
}

/// A bound type as Kotlin writes it, `?` included: `Outcome<Any?>`. The
/// shared `Type::written` leaves the `?` out.
fn written_with_nullability(ty: &Type) -> String {
    let arguments = if ty.arguments.is_empty() {
        String::new()
    } else {
        let inner: Vec<String> = ty.arguments.iter().map(written_with_nullability).collect();
        format!("<{}>", inner.join(", "))
    };
    // A bare `?` argument is the star projection.
    let name = if ty.name == "?" && ty.wildcard.is_none() {
        "*"
    } else {
        ty.name.as_str()
    };
    format!(
        "{}{name}{arguments}{}{}",
        ty.wildcard.unwrap_or_default(),
        "[]".repeat(ty.dimensions),
        if ty.nullable { "?" } else { "" }
    )
}

/// `head` with ` = value` when there is a default `value`, as written.
fn append_default(head: String, value: Option<&Syn>) -> String {
    match value {
        Some(value) => format!("{head} = {}", value.text),
        None => head,
    }
}

/// The return type of a function. A block body with no type written
/// returns `Unit`; an expression body with none has no type to show.
fn function_returns(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
) -> Option<String> {
    if let Some(written) = returned_type(snapshot, found, declaration) {
        return Some(written);
    }
    let expression_body = declaration
        .node
        .first("function_body")
        .is_some_and(|body| body.first("=").is_some());
    (!expression_body).then(|| "Unit".to_owned())
}

#[cfg(test)]
#[path = "signature_tests.rs"]
mod tests;
