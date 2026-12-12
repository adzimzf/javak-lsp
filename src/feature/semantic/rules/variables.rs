//! Locals read before they are assigned, and what is never used.

use super::*;

/// `return n;` of a local no path assigns before.
pub(super) fn unassigned_reads(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for local in locals(file) {
        if local.initialized || local.declaration.kind != "local_variable_declaration" {
            continue;
        }
        // The statements after the declaration, in its block.
        let path = path_to(local.callable, local.name.start);
        let Some(block) = path
            .iter()
            .rev()
            .find(|node| matches!(node.kind.as_str(), "block" | "constructor_body"))
        else {
            continue;
        };
        let after: Vec<&Syn> = block
            .children
            .iter()
            .filter(|child| child.start >= local.declaration.end)
            .collect();
        let mut state = Assigned::No;
        for statement in after {
            match assignment_through(statement, &local.name.text, state, &mut reports) {
                Some(next) => state = next,
                None => break,
            }
            if state == Assigned::Yes {
                break;
            }
        }
    }
    reports
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Assigned {
    No,
    Yes,
}

/// The identifiers of `node` that name a variable `name`: not a method's
/// or a field's name after a `.`, nor a declaration's.
fn variable_mentions<'a>(node: &'a Syn, name: &str) -> Vec<&'a Syn> {
    let mut found = Vec::new();
    each_with_ancestors(node, &mut Vec::new(), &mut |identifier, ancestors| {
        if identifier.kind != "identifier" || identifier.text != name {
            return;
        }
        let member = ancestors.last().is_some_and(|parent| {
            (parent.kind == "field_access"
                && parent
                    .child("field")
                    .is_some_and(|field| field.start == identifier.start))
                || (parent.kind == "method_invocation"
                    && parent
                        .child("name")
                        .is_some_and(|called| called.start == identifier.start))
                || parent.kind == "method_reference"
        });
        if !member {
            found.push(identifier);
        }
    });
    found
}

/// Follows `statement` for the local `name`, `state` the state before it:
/// reports a read while it is unassigned, and gives the state after it,
/// `None` where it cannot follow (stop: say nothing more).
fn assignment_through(
    statement: &Syn,
    name: &str,
    state: Assigned,
    reports: &mut Vec<Report>,
) -> Option<Assigned> {
    if state == Assigned::Yes {
        return Some(Assigned::Yes);
    }
    if variable_mentions(statement, name).is_empty() {
        return Some(state);
    }
    // A class declared in between has variables of its own.
    if statement
        .walk()
        .into_iter()
        .any(|node| TYPE_BODIES.contains(&node.kind.as_str()) || node.kind == "lambda_expression")
    {
        return None;
    }
    match statement.kind.as_str() {
        "expression_statement" | "return_statement" | "local_variable_declaration" => {
            // Reads before the first assignment, in source order.
            let mut assigned = false;
            for node in statement.walk() {
                if node.kind == "assignment_expression"
                    && node
                        .child("left")
                        .is_some_and(|left| left.kind == "identifier" && left.text == name)
                    && node
                        .child("operator")
                        .is_none_or(|operator| operator.text == "=")
                {
                    // Its right side is read first.
                    if let Some(right) = node.child("right") {
                        for read in variable_mentions(right, name) {
                            reports.push(on(
                                read,
                                format!("The local variable {name} may not have been initialized"),
                            ));
                        }
                    }
                    assigned = true;
                    break;
                }
            }
            if assigned {
                return Some(Assigned::Yes);
            }
            for read in variable_mentions(statement, name) {
                reports.push(on(
                    read,
                    format!("The local variable {name} may not have been initialized"),
                ));
            }
            Some(state)
        }
        "if_statement" => {
            let condition = statement.child("condition")?;
            if !variable_mentions(condition, name).is_empty() {
                return None;
            }
            // A branch that cannot end normally leaves it as assigned as the
            // others do.
            let surely = |branch: &Syn| -> Option<bool> {
                let assigns = assigns_surely(branch, name)?;
                Some(assigns || completes_normally(branch) == Some(false))
            };
            let then_assigns = surely(statement.child("consequence")?)?;
            let else_assigns = match statement.child("alternative") {
                Some(alternative) => surely(alternative)?,
                None => false,
            };
            Some(if then_assigns && else_assigns {
                Assigned::Yes
            } else {
                Assigned::No
            })
        }
        _ => None,
    }
}

/// Whether a statement assigns `name` on every path, reading it nowhere
/// before: `None` where that is not plain.
fn assigns_surely(statement: &Syn, name: &str) -> Option<bool> {
    let mut quiet = Vec::new();
    let statements: Vec<&Syn> = if statement.kind == "block" {
        statement
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "{" | "}"))
            .collect()
    } else {
        vec![statement]
    };
    let mut state = Assigned::No;
    for inner in statements {
        state = assignment_through(inner, name, state, &mut quiet)?;
    }
    if !quiet.is_empty() {
        return None;
    }
    Some(state == Assigned::Yes)
}

/// Locals never read, private methods and types never used.
pub(super) fn unused(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    if file.text.contains("lombok") || file.text.contains("SuppressWarnings") {
        return reports;
    }
    for local in locals(file) {
        if local.declaration.kind != "local_variable_declaration" {
            continue;
        }
        let read = uses_of(&local, local.callable).into_iter().any(|use_| {
            let path = path_to(local.callable, use_.start);
            let ancestors: Vec<&Syn> = path[..path.len().saturating_sub(1)].to_vec();
            // Assigned with `=`, it is not read; `n++` reads it.
            !written_by(use_, &ancestors).is_some_and(|(_, operator)| operator == "=")
        });
        if !read {
            reports.push(Report {
                unnecessary: true,
                ..warning(
                    local.name.start,
                    local.name.end,
                    format!(
                        "The value of the local variable {} is not used",
                        local.name.text
                    ),
                )
            });
        }
    }
    let words = words_of(file);
    each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
        let is_private = modifiers_say(node, "private");
        if !is_private {
            return;
        }
        let Some(name) = node.child("name") else {
            return;
        };
        let count = words.iter().filter(|word| **word == name.text).count();
        if count > 1 {
            return;
        }
        // What serialization calls, unseen.
        const SERIALIZATION: &[&str] = &[
            "writeObject",
            "readObject",
            "readObjectNoData",
            "writeReplace",
            "readResolve",
        ];
        match node.kind.as_str() {
            "method_declaration" if SERIALIZATION.contains(&name.text.as_str()) => {}
            "method_declaration" => {
                let Some(owner) = qualified_owner_of_member(ancestors) else {
                    return;
                };
                let parameters: Vec<String> =
                    super::super::parameters(node, &super::super::Bindings::new())
                        .into_iter()
                        .map(|parameter| parameter.written)
                        .collect();
                let (start, end) = signature_range(node).unwrap_or((name.start, name.end));
                reports.push(Report {
                    unnecessary: true,
                    ..warning(
                        start,
                        end,
                        format!(
                            "The method {}({}) from the type {owner} is never used locally",
                            name.text,
                            parameters.join(", ")
                        ),
                    )
                });
            }
            "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration" => {
                let Some(owner) = qualified_owner_of_member(ancestors) else {
                    return;
                };
                reports.push(Report {
                    unnecessary: true,
                    ..warning(
                        name.start,
                        name.end,
                        format!("The type {owner}.{} is never used locally", name.text),
                    )
                });
            }
            _ => {}
        }
    });
    reports
}

/// The type whose body a member sits in, as `Outer.Inner`.
fn qualified_owner_of_member(ancestors: &[&Syn]) -> Option<String> {
    let body = ancestors.last()?;
    if !TYPE_BODIES.contains(&body.kind.as_str()) {
        return None;
    }
    let owner = ancestors.get(ancestors.len().checked_sub(2)?)?;
    qualified_owner(owner, &ancestors[..ancestors.len() - 2])
}

/// The identifiers the file writes, its comments and literals aside.
fn words_of(file: &FileView) -> Vec<&str> {
    file.tree
        .walk()
        .into_iter()
        .filter(|node| matches!(node.kind.as_str(), "identifier" | "type_identifier"))
        .map(|node| node.text.as_str())
        .collect()
}
