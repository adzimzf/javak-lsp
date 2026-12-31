//! The value of a branch of a Kotlin `if`, read from its tree.

use crate::parser::Syn;

/// What a branch of a Kotlin `if` evaluates to: its last statement.
pub(super) fn branch_value(branch: &Syn) -> Option<&Syn> {
    if branch.kind != "block" {
        return Some(branch);
    }
    let last = branch.children.iter().rev().find(|child| {
        !matches!(
            child.kind.as_str(),
            "{" | "}" | "comment" | "block_comment" | "line_comment"
        )
    })?;
    if last.kind == "expression_statement" {
        last.children.first()
    } else {
        Some(last)
    }
}
