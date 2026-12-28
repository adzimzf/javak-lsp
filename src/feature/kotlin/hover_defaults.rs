//! The header of a parameter: `name: Type`, with ` = ...` when it has a
//! default. The default is written on the parameter, or it is inherited from
//! the function an `override` overrides or the `expect` an `actual` matches,
//! the same sources a function's own header uses (see `hover.rs`).

use super::hover::{Declaration, expect_defaults, inherited_defaults, modifiers_of, parameter, with_outer_types};
use crate::feature::semantic::{Found, Snapshot};
use crate::parser::Syn;

/// The header of the parameter `declaration`, with ` = ...` if it has a default.
pub(super) fn parameter_header(snapshot: &Snapshot, found: &Found<'_>, declaration: &Declaration<'_>) -> String {
    let text = with_outer_types(snapshot, found, declaration, &parameter(declaration.node, &[]));
    if has_default(snapshot, found, declaration) {
        format!("{text} = ...")
    } else {
        text
    }
}

fn has_default(snapshot: &Snapshot, found: &Found<'_>, declaration: &Declaration<'_>) -> bool {
    let Some(list) = declaration.parents.last() else {
        return false;
    };
    // A parameter of a function; a primary constructor's is a class parameter.
    if list.kind != "function_value_parameters" {
        return false;
    }
    let children = &list.children;
    let Some(index) = children
        .iter()
        .position(|child| std::ptr::eq(child, declaration.node))
    else {
        return false;
    };
    // The grammar writes the `=` of a default next to the parameter, in its list.
    if children.get(index + 1).is_some_and(|next| next.kind == "=") {
        return true;
    }
    let Some(at) = declaration.parents.len().checked_sub(2) else {
        return false;
    };
    let function = declaration.parents[at];
    if function.kind != "function_declaration" {
        return false;
    }
    let position = children[..index]
        .iter()
        .filter(|child| child.kind == "parameter")
        .count();
    inherited_of(snapshot, found, function)
        .get(position)
        .copied()
        .unwrap_or(false)
}

/// The defaults the function `function` takes from what it overrides or
/// matches. The function is found by its name, so the helpers that look it up
/// work on the function and not on the parameter that was hovered.
fn inherited_of(snapshot: &Snapshot, found: &Found<'_>, function: &Syn) -> Vec<bool> {
    let Some(name) = function.child("name") else {
        return Vec::new();
    };
    let Some(function_found) = snapshot.declaration_at(&found.file.uri, name.start) else {
        return Vec::new();
    };
    let words = modifiers_of(function, found.file.library).words;
    if words.iter().any(|word| word == "override") {
        inherited_defaults(snapshot, &function_found, function)
    } else if words.iter().any(|word| word == "actual") && found.file.library {
        expect_defaults(snapshot, &function_found)
    } else {
        Vec::new()
    }
}
