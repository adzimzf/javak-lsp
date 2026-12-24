//! The inspection `UnusedReceiverParameter`: an extension whose body never
//! reads its receiver, `val <T> Builder<T>.size: Builder<Int> get() = TODO()`
//! or `fun <T> Builder<T>.pass(block: (T) -> Unit) {}`. It is a warning on the
//! receiver type.
//!
//! Only a body that cannot read the receiver is judged: an empty block, or a
//! call of `TODO` with no argument or one string. The Kotlin LSP reports the
//! inspection only for a file with an error in it, so the caller asks for
//! this only then. When the check cannot be sure, it reports nothing.

use crate::feature::Problem;
use crate::feature::semantic::FileView;
use crate::parser::Syn;

pub(super) fn problems(file: &FileView) -> Vec<Problem> {
    file.tree
        .walk()
        .into_iter()
        .filter(|node| matches!(node.kind.as_str(), "method_declaration" | "field_declaration"))
        .filter(|node| node.children.iter().all(|child| child.kind != "setter"))
        .filter(|node| is_unused(node))
        .filter_map(|node| node.child("receiver"))
        .map(|receiver| Problem {
            at: receiver.start,
            end: receiver.end,
            code: "UnusedReceiverParameter",
            message: "Receiver parameter is never used".to_owned(),
            warning: true,
            unnecessary: true,
            data: Some(serde_json::json!({
                "diagnosticSource": {"name": "inspection"},
                "fixes": [],
            })),
        })
        .collect()
}

/// Whether the declaration has a receiver and a body that cannot read it.
fn is_unused(declaration: &Syn) -> bool {
    if declaration.child("receiver").is_none() {
        return false;
    }
    if declaration.kind == "method_declaration" {
        return declaration
            .child("body")
            .is_some_and(|body| body.kind == "block" && body.children.len() == 2)
            || declaration.first("function_body").is_some_and(only_todo);
    }
    declaration
        .first("getter")
        .and_then(|getter| getter.first("function_body"))
        .is_some_and(only_todo)
}

/// `= TODO()` or `= TODO("text")`.
fn only_todo(body: &Syn) -> bool {
    let [_, call] = body.children.as_slice() else {
        return false;
    };
    call.kind == "method_invocation"
        && call.child("name").is_some_and(|name| name.text == "TODO")
        && call.child("arguments").is_some_and(|arguments| {
            arguments
                .children
                .iter()
                .all(|argument| matches!(argument.kind.as_str(), "(" | ")" | "string_literal"))
        })
}
