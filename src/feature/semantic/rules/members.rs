//! Final fields assigned twice, member declarations and constructors.

use super::*;

/// The field a statement of a constructor assigns with `=`: `this.val = v;`
/// or `val = v;` when no parameter hides the field.
fn assigned_field<'a>(statement: &'a Syn, parameters: &[&str]) -> Option<(&'a Syn, &'a str)> {
    if statement.kind != "expression_statement" {
        return None;
    }
    let assignment = statement
        .children
        .iter()
        .find(|child| child.kind == "assignment_expression")?;
    if assignment
        .child("operator")
        .is_some_and(|operator| operator.text != "=")
    {
        return None;
    }
    let left = assignment.child("left")?;
    match left.kind.as_str() {
        "field_access"
            if left
                .child("object")
                .is_some_and(|object| object.kind == "this") =>
        {
            let field = left.child("field")?;
            Some((field, field.text.as_str()))
        }
        "identifier" if !parameters.contains(&left.text.as_str()) => {
            Some((left, left.text.as_str()))
        }
        _ => None,
    }
}

/// A blank final field a constructor assigns again on its own straight
/// path: `this.val = v; this.val = v;`.
pub(super) fn final_fields_assigned_twice(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    for class in file.tree.walk() {
        if class.kind != "class_declaration" && class.kind != "enum_declaration" {
            continue;
        }
        let Some(body) = class.child("body") else {
            continue;
        };
        let blank: Vec<&str> = body
            .children
            .iter()
            .filter(|member| member.kind == "field_declaration" && modifiers_say(member, "final"))
            .flat_map(|field| field.all("variable_declarator"))
            .filter(|declarator| declarator.child("value").is_none())
            .filter_map(|declarator| declarator.child("name").map(|named| named.text.as_str()))
            .collect();
        if blank.is_empty() {
            continue;
        }
        for constructor in body
            .children
            .iter()
            .filter(|member| member.kind == "constructor_declaration")
        {
            let Some(block) = constructor.child("body") else {
                continue;
            };
            // `this(…)` hands the construction over: the rule is another.
            if block.children.iter().any(|statement| {
                statement.kind == "explicit_constructor_invocation"
                    && statement
                        .child("constructor")
                        .is_some_and(|called| called.kind == "this")
            }) {
                continue;
            }
            let parameters: Vec<&str> = constructor
                .child("parameters")
                .map(|list| {
                    list.children
                        .iter()
                        .filter(|parameter| {
                            matches!(
                                parameter.kind.as_str(),
                                "formal_parameter" | "spread_parameter"
                            )
                        })
                        .filter_map(|parameter| {
                            parameter.child("name").map(|named| named.text.as_str())
                        })
                        .collect()
                })
                .unwrap_or_default();
            let mut assigned: Vec<&str> = Vec::new();
            for statement in &block.children {
                let Some((left, field)) = assigned_field(statement, &parameters) else {
                    continue;
                };
                if !blank.contains(&field) {
                    continue;
                }
                if assigned.contains(&field) {
                    reports.push(on(
                        left,
                        format!("The final field {field} may already have been assigned"),
                    ));
                } else {
                    assigned.push(field);
                }
            }
        }
    }
    reports
}

/// The type a node is a member of, by name.
fn owner_name<'a>(ancestors: &[&'a Syn]) -> Option<&'a str> {
    ancestors
        .iter()
        .rev()
        .find(|around| is_type_declaration(around))
        .and_then(|owner| owner.child("name"))
        .map(|name| name.text.as_str())
}

/// What a member's own declaration says wrong of itself: modifiers that
/// contradict, no result type, a constructor that calls itself, a
/// parameter written twice, an interface method that has a body, a generic
/// array, an inner class created where no instance of its outer exists.
pub(super) fn member_rules(file: &FileView) -> Vec<Report> {
    let mut reports = Vec::new();
    each_with_ancestors(
        &file.tree,
        &mut Vec::new(),
        &mut |node, ancestors| match node.kind.as_str() {
            "method_declaration" | "constructor_declaration" => {
                let Some(name) = node.child("name") else {
                    return;
                };
                let (start, end) = signature_range(node).unwrap_or((name.start, name.end));
                if node.kind == "method_declaration" {
                    let visibilities = ["public", "protected", "private"]
                        .iter()
                        .filter(|word| modifiers_say(node, word))
                        .count();
                    if visibilities > 1
                        && let Some(owner) = owner_name(ancestors)
                    {
                        reports.push(error(start, end, format!("The method {} in type {owner} can only set one of public / protected / private", name.text)));
                    }
                    let in_interface = ancestors
                        .last()
                        .is_some_and(|body| body.kind == "interface_body");
                    if in_interface
                        && node.child("body").is_some()
                        && !["default", "static", "private"]
                            .iter()
                            .any(|word| modifiers_say(node, word))
                    {
                        reports.push(error(
                            start,
                            end,
                            "Abstract methods do not specify a body".to_owned(),
                        ));
                    }
                } else {
                    let in_class = ancestors
                        .last()
                        .is_some_and(|body| body.kind == "class_body")
                        && ancestors.len() >= 2
                        && matches!(
                            ancestors[ancestors.len() - 2].kind.as_str(),
                            "class_declaration" | "enum_declaration"
                        );
                    if in_class && owner_name(ancestors).is_some_and(|owner| owner != name.text) {
                        reports.push(error(
                            start,
                            end,
                            "Return type for the method is missing".to_owned(),
                        ));
                    }
                }
                if let Some(parameters) = node.child("parameters") {
                    let mut seen: Vec<&str> = Vec::new();
                    for parameter in parameters
                        .children
                        .iter()
                        .filter(|parameter| parameter.kind == "formal_parameter")
                    {
                        let Some(named) = parameter.child("name") else {
                            continue;
                        };
                        if seen.contains(&named.text.as_str()) {
                            reports.push(on(named, format!("Duplicate parameter {}", named.text)));
                        } else {
                            seen.push(&named.text);
                        }
                    }
                }
                if node.kind == "constructor_declaration" {
                    reports.extend(recursive_constructor(node, ancestors));
                }
            }
            "array_creation_expression" => {
                let Some(element) = node
                    .child("type")
                    .filter(|element| element.kind == "generic_type")
                else {
                    return;
                };
                let open = element.first("type_arguments").is_some_and(|arguments| {
                    arguments
                        .children
                        .iter()
                        .filter(|argument| !matches!(argument.kind.as_str(), "<" | ">" | ","))
                        .all(|argument| argument.kind == "wildcard" && argument.children.len() == 1)
                });
                if !open {
                    reports.push(on(
                        node,
                        format!(
                            "Cannot create a generic array of {}",
                            collapse(&element.text)
                        ),
                    ));
                }
            }
            "object_creation_expression" => reports.extend(inner_without_outer(node, ancestors)),
            _ => {}
        },
    );
    reports
}

/// `this();` in the one constructor of that many parameters.
fn recursive_constructor(constructor: &Syn, ancestors: &[&Syn]) -> Option<Report> {
    let body = constructor.child("body")?;
    let call = body.children.iter().find(|statement| {
        statement.kind == "explicit_constructor_invocation"
            && statement
                .child("constructor")
                .is_some_and(|called| called.kind == "this")
    })?;
    let arguments = call.child("arguments")?;
    let given = arguments
        .children
        .iter()
        .filter(|argument| !matches!(argument.kind.as_str(), "(" | ")" | ","))
        .count();
    let parameters = constructor.child("parameters")?;
    let own: Vec<&Syn> = parameters
        .children
        .iter()
        .filter(|parameter| {
            matches!(
                parameter.kind.as_str(),
                "formal_parameter" | "spread_parameter"
            )
        })
        .collect();
    if own.len() != given
        || own
            .iter()
            .any(|parameter| parameter.kind == "spread_parameter")
    {
        return None;
    }
    let class_body = ancestors.last()?;
    let same_arity = class_body
        .children
        .iter()
        .filter(|member| member.kind == "constructor_declaration")
        .filter(|member| {
            member.child("parameters").is_some_and(|list| {
                list.children
                    .iter()
                    .filter(|parameter| {
                        matches!(
                            parameter.kind.as_str(),
                            "formal_parameter" | "spread_parameter"
                        )
                    })
                    .count()
                    == given
            })
        })
        .count();
    if same_arity != 1 {
        return None;
    }
    let types: Vec<String> = own
        .iter()
        .filter_map(|parameter| {
            parameter
                .child("type")
                .map(|written| collapse(&written.text))
        })
        .collect();
    let name = constructor.child("name")?;
    Some(on(
        call,
        format!(
            "Recursive constructor invocation {}({})",
            name.text,
            types.join(", ")
        ),
    ))
}

/// `new Inner()` in a static member of the class that declares the inner
/// (not static) class `Inner`.
fn inner_without_outer(creation: &Syn, ancestors: &[&Syn]) -> Option<Report> {
    if creation.children.first()?.kind != "new" {
        return None;
    }
    let created = creation
        .child("type")
        .filter(|written| written.kind == "type_identifier")?;
    let mut in_static = false;
    for (index, around) in ancestors.iter().enumerate().rev() {
        match around.kind.as_str() {
            "method_declaration" | "field_declaration" | "static_initializer"
                if around.kind == "static_initializer" || modifiers_say(around, "static") =>
            {
                in_static = true
            }
            "lambda_expression" => {}
            "class_body" => {
                let owner = ancestors
                    .get(index.checked_sub(1)?)
                    .filter(|owner| owner.kind == "class_declaration")?;
                let declared = around.children.iter().any(|member| {
                    member.kind == "class_declaration"
                        && !modifiers_say(member, "static")
                        && member
                            .child("name")
                            .is_some_and(|name| name.text == created.text)
                });
                if !(declared && in_static) {
                    return None;
                }
                let outer = &owner.child("name")?.text;
                return Some(on(
                    creation,
                    format!(
                        "No enclosing instance of type {outer} is accessible. Must qualify the allocation with an enclosing instance of type {outer} (e.g. x.new A() where x is an instance of {outer})."
                    ),
                ));
            }
            _ => {}
        }
    }
    None
}
