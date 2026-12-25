//! The type of a Kotlin `if` or `when` used as a value, where every branch
//! builds the same type: that type is the one of the expression.

use super::*;

impl Snapshot {
    /// The type of the `if` or `when` expression `value` when it has an
    /// `else` and each of its branches ends with a call that gives the same
    /// type. Branches of other types have a common supertype that is not
    /// read here, so they give none.
    pub(super) fn type_of_agreeing_branches(
        &self,
        value: &Syn,
        from: &FileView,
    ) -> Option<Type> {
        let branches = branch_bodies(value)?;
        let mut common: Option<Type> = None;
        for branch in branches {
            let body = branch_result(branch)?;
            if body.kind != "method_invocation" {
                return None;
            }
            let found = self.type_of_expression(body, from)?;
            match &common {
                Some(first) if first.written() != found.written() => return None,
                Some(_) => {}
                None => common = Some(found),
            }
        }
        common
    }
}

/// The bodies of the branches of `value`, when it is an `if` with an
/// `else` or a `when` with an `else` entry.
fn branch_bodies(value: &Syn) -> Option<Vec<&Syn>> {
    match value.kind.as_str() {
        "if_expression" => {
            value.first("else")?;
            let bodies: Vec<&Syn> = value
                .children
                .iter()
                .filter(|child| {
                    child.field.as_deref() != Some("condition")
                        && matches!(
                            child.kind.as_str(),
                            "block" | "method_invocation" | "identifier" | "field_access"
                        )
                })
                .collect();
            (bodies.len() == 2).then_some(bodies)
        }
        "when_expression" => {
            let entries: Vec<&Syn> = value.all("when_entry").collect();
            let has_else = entries.iter().any(|entry| entry.first("else").is_some());
            let mut bodies = Vec::new();
            for entry in &entries {
                let arrow = entry.children.iter().position(|child| child.kind == "->")?;
                bodies.push(entry.children.get(arrow + 1)?);
            }
            (has_else && !bodies.is_empty()).then_some(bodies)
        }
        _ => None,
    }
}

/// What a branch evaluates to: its last statement.
fn branch_result(branch: &Syn) -> Option<&Syn> {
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
