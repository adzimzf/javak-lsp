//! Parts of a Java hover for a Kotlin file: which methods IntelliJ infers
//! `@Contract(pure = true)` for, and the header of an enum constant.

use crate::feature::semantic::Found;
use crate::parser::Syn;

use super::java_hover::kotlin_fields;

/// Whether a method is a single `return …;` of a field the class declares
/// (`return field;`, `return this.field;`) or of a value worked out from names,
/// literals and the operators `+`, `-`, `*` alone (`return n * 2;`): it
/// writes nothing and calls nothing, so IntelliJ infers it `pure`.
pub(super) fn returns_a_pure_value(method: &Syn, class: &Syn) -> bool {
    let Some(body) = method.child("body") else {
        return false;
    };
    let statements: Vec<&Syn> = body
        .children
        .iter()
        .filter(|child| child.kind.ends_with("statement") || child.kind.ends_with("declaration"))
        .collect();
    let [statement] = statements.as_slice() else {
        return false;
    };
    if statement.kind != "return_statement" {
        return false;
    }
    let returned = statement
        .text
        .trim()
        .trim_start_matches("return")
        .trim()
        .trim_end_matches(';')
        .trim();
    let name = returned.strip_prefix("this.").unwrap_or(returned);
    if !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && class
            .first("class_body")
            .is_some_and(|body| declares_field(body, name))
    {
        return true;
    }
    statement
        .children
        .iter()
        .find(|child| child.kind == "binary_expression")
        .is_some_and(is_plain_arithmetic)
}

/// Whether `expression` is made of names, number literals, parentheses and
/// `+`, `-`, `*` only.
fn is_plain_arithmetic(expression: &Syn) -> bool {
    match expression.kind.as_str() {
        "identifier" | "decimal_integer_literal" | "decimal_floating_point_literal" => true,
        "parenthesized_expression" => expression
            .children
            .iter()
            .all(|child| matches!(child.kind.as_str(), "(" | ")") || is_plain_arithmetic(child)),
        "binary_expression" => {
            let operator = expression.child("operator").map(|op| op.text.as_str());
            matches!(operator, Some("+" | "-" | "*"))
                && ["left", "right"]
                    .iter()
                    .all(|side| expression.child(side).is_some_and(is_plain_arithmetic))
        }
        _ => false,
    }
}

fn declares_field(body: &Syn, name: &str) -> bool {
    body.children.iter().any(|member| {
        member.kind == "field_declaration"
            && kotlin_fields(member)
                .is_some_and(|fields| fields.iter().any(|(field, _)| field.text == name))
    })
}

/// The Java header (`Color GREEN()` and its ordinal) and the Kotlin line
/// (`GREEN`) of the enum constant `found` of `owner`.
pub(super) fn enum_constant(owner: &Found, found: &Found) -> Option<(String, String)> {
    let ordinal = owner
        .node
        .first("enum_body")?
        .all("enum_constant")
        .position(|constant| constant.start == found.node.start)?;
    Some((
        format!(
            "{} {}()\n// Enum constant ordinal: {ordinal}",
            owner.name.text, found.name.text
        ),
        found.name.text.clone(),
    ))
}

/// Whether a constructor is `@Contract(pure = true)`: its body is empty, or
/// only assigns fields a new object, a name or a literal.
pub(super) fn constructor_is_pure(constructor: &Syn) -> bool {
    let Some(body) = constructor.child("body") else {
        return false;
    };
    body.children
        .iter()
        .filter(|child| child.kind.ends_with("statement"))
        .all(|statement| {
            statement.kind == "expression_statement"
                && statement
                    .first("assignment_expression")
                    .and_then(|assignment| assignment.child("right"))
                    .is_some_and(|value| {
                        let text = value.text.trim();
                        text.strip_prefix("new ").map_or_else(
                            || text.chars().all(|c| c.is_alphanumeric() || c == '_'),
                            |created| created.ends_with("()") && created.matches('(').count() == 1,
                        )
                    })
        })
}
