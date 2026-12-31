//! Whether the bounds an extension writes for its type parameters hold for
//! the value it is called on.

use super::hover::{Declaration, is_type_node, type_text};
use super::inference;
use crate::feature::semantic::{FileView, Found, Snapshot};
use crate::parser::Position;

/// The type an extension is declared on, as written.
pub(super) fn receiver_text(declaration: &Declaration<'_>) -> Option<String> {
    let node = declaration.node;
    let end = match node.kind.as_str() {
        "function_declaration" => node.child("name")?.start,
        _ => node.first("variable_declaration")?.start,
    };
    node.children
        .iter()
        .take_while(|child| child.start < end)
        .find(|child| is_type_node(child))
        .map(type_text)
}

/// Whether the bound of an extension's own type parameter, where the
/// receiver is that parameter, holds for the value's type
/// (`T : Annotation` of `annotationClass`).
pub(super) fn receiver_bound_holds(declaration: &Declaration<'_>, family: &[Found<'_>]) -> bool {
    let Some(receiver) = receiver_text(declaration) else {
        return true;
    };
    let receiver = receiver.trim_end_matches('?');
    let Some(parameters) = declaration.node.first("type_parameters") else {
        return true;
    };
    let declared: Vec<&str> = parameters
        .all("type_parameter")
        .filter_map(|parameter| parameter.first("identifier").map(|name| name.text.as_str()))
        .collect();
    if !declared.contains(&receiver) {
        return true;
    }
    // The inline bound (`<T : A>`) and every `where T : B` clause must hold.
    let mut bounds: Vec<String> = Vec::new();
    for parameter in parameters.all("type_parameter") {
        let named = parameter
            .first("identifier")
            .is_some_and(|name| name.text == receiver);
        if named && let Some(bound) = parameter.children.iter().find(|child| is_type_node(child)) {
            bounds.push(type_text(bound));
        }
    }
    if let Some(constraints) = declaration.node.first("type_constraints") {
        for constraint in constraints.all("type_constraint") {
            let named = constraint
                .first("identifier")
                .is_some_and(|name| name.text == receiver);
            if named && let Some(bound) = constraint.children.iter().find(|child| is_type_node(child)) {
                bounds.push(type_text(bound));
            }
        }
    }
    bounds.iter().all(|bound| {
        let bound = bound.trim_end_matches('?');
        let bound = bound.split('<').next().unwrap_or(bound);
        // A bound on another type parameter (`C : R`) is inferred.
        bound == "Any"
            || declared.contains(&bound)
            || family.iter().any(|class| class.name.text == bound)
    })
}

/// Whether the types the receiver's arguments fix for the extension's own
/// type parameters meet the bounds written for them (`T : Comparable<T>` of
/// `Iterable<T>.max()` is not met by a `List<Node>`). A type whose supertypes
/// are not known (an unresolved name) meets every bound; a type parameter of
/// the code calling, written without a bound, meets `Any` only. The parameter
/// that is the receiver itself is checked by [`receiver_bound_holds`].
pub(super) fn argument_bounds_hold(
    world: &Snapshot,
    probe_file: &FileView,
    at: Position,
    declaration: &Declaration<'_>,
    bindings: &crate::feature::semantic::Bindings,
    unbounded: &[String],
) -> bool {
    let receiver = receiver_text(declaration).unwrap_or_default();
    let receiver = receiver.trim_end_matches('?');
    let declared = inference::bounds(declaration);
    declared.iter().all(|(name, bounds)| {
        if name == receiver {
            return true;
        }
        let Some(actual) = bindings.get(name) else {
            return true;
        };
        // A star projection reads as its upper bound `Any?`, which meets
        // only a bound of `Any` or of another parameter of the extension
        // (`T : S` of `reduce`): `T : Comparable<T>` of `max()` is not met.
        if inference::kotlin_written(actual) == "*" {
            return bounds.iter().all(|bound| {
                let bound = bound.trim_end_matches('?');
                let bound = bound.split('<').next().unwrap_or(bound);
                bound == "Any" || declared.iter().any(|(other, _)| other == bound)
            });
        }
        let family = world.family_at(actual, probe_file, at);
        if family.is_empty() && !unbounded.contains(&actual.name) {
            return true;
        }
        bounds.iter().all(|bound| {
            let bound = bound.trim_end_matches('?');
            let bound = bound.split('<').next().unwrap_or(bound);
            bound == "Any"
                || declared.iter().any(|(other, _)| other == bound)
                || family.iter().any(|class| class.name.text == bound)
        })
    })
}
