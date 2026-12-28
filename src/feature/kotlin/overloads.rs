//! Which overload of a supertype an override documents itself from.

use super::hover::{declaration_at, is_type_node, leaf_words, type_text};
use crate::feature::semantic::Found;
use crate::parser::Syn;
use crate::parser::kotlin::raw_tree;

/// The parameter types of a function as written, `vararg String` for a
/// vararg: what an override and the function it overrides agree on.
pub(super) fn parameter_types(function: &Syn) -> Vec<String> {
    let Some(parameters) = function.first("function_value_parameters") else {
        return Vec::new();
    };
    parameters
        .all("parameter")
        .map(|parameter| {
            let mut words = Vec::new();
            if let Some(modifiers) = parameter.first("parameter_modifiers") {
                leaf_words(modifiers, &mut words);
            }
            let vararg = if words.iter().any(|word| word == "vararg") {
                "vararg "
            } else {
                ""
            };
            let written = parameter
                .children
                .iter()
                .find(|child| is_type_node(child))
                .map(type_text)
                .unwrap_or_default();
            format!("{vararg}{written}")
        })
        .collect()
}

/// Of the same-named members of a supertype, only the overloads `function`
/// overrides: those with its parameter types. A type variable of the
/// supertype makes the types differ in text, so the ones of its arity are
/// kept when none agrees, and none when no arity does.
pub(super) fn keep_overloads_of_signature(same: &mut Vec<Found<'_>>, function: &Syn) {
    if same.is_empty() || function.kind != "function_declaration" {
        return;
    }
    let wanted = parameter_types(function);
    let signatures: Vec<Option<Vec<String>>> = same
        .iter()
        .map(|member| {
            let raw = raw_tree(&member.file.text)?;
            let declaration = declaration_at(&raw, member.name.start)?;
            Some(parameter_types(declaration.node))
        })
        .collect();
    let exact = |signature: &Option<Vec<String>>| signature.as_ref() == Some(&wanted);
    let same_arity = |signature: &Option<Vec<String>>| {
        signature
            .as_ref()
            .is_some_and(|types| types.len() == wanted.len())
    };
    let test: &dyn Fn(&Option<Vec<String>>) -> bool = if signatures.iter().any(exact) {
        &exact
    } else if signatures.iter().any(same_arity) {
        &same_arity
    } else if signatures.iter().any(Option::is_some) {
        // No overload of this arity: none of them is overridden.
        same.clear();
        return;
    } else {
        return;
    };
    let mut index = 0;
    same.retain(|_| {
        let keep = test(&signatures[index]);
        index += 1;
        keep
    });
}
