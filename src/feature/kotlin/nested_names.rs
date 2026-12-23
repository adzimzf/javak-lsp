//! A nested Java type written the way the Kotlin LSP writes it: with the
//! types it is nested in (`Outer.Inner!`, not `Inner!`).

use crate::feature::semantic::{Found, Snapshot, type_parameter_names};

use super::java_hover::{collapsed, method_header_in, is_type_declaration, outer_names, outer_of};

/// `text`, a type or a header written in the Java file of `declaration`,
/// with each simple name of a nested type written after its outer types.
/// A name that has a dot before or after it is already qualified. A type
/// parameter keeps its name.
pub(super) fn with_outer_types(snapshot: &Snapshot, declaration: &Found, text: &str) -> String {
    let mut parameters = type_parameter_names(declaration.node);
    let mut outer = outer_of(declaration);
    while let Some(owner) = outer {
        parameters.extend(type_parameter_names(owner.node));
        outer = outer_of(&owner);
    }
    let mut written = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_alphabetic() || c == '_') {
        written.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(tail.len());
        let token = &tail[..end];
        let qualified = rest[..start].ends_with('.') || tail[end..].starts_with('.');
        let outers = (!qualified
            && token.starts_with(char::is_uppercase)
            && !parameters.iter().any(|name| name == token))
        .then(|| snapshot.type_named(token, declaration.file))
        .flatten()
        .filter(|class| is_type_declaration(&class.node.kind))
        .map(|class| outer_names(&class))
        .unwrap_or_default();
        for outer in outers {
            written.push_str(&outer);
            written.push('.');
        }
        written.push_str(token);
        rest = &tail[end..];
    }
    written.push_str(rest);
    written
}

/// The Java header of the method `found`, as a Kotlin completion lists it,
/// with its nested types written after their outer types.
pub(super) fn method_header(snapshot: &Snapshot, found: &Found) -> Option<String> {
    method_header_in(
        found.node,
        &|text| with_outer_types(snapshot, found, &collapsed(text)),
        false,
        false,
    )
}
