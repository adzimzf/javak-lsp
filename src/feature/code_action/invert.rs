use super::*;

// ------------------------------------------------------- invert condition

/// `Invert conditions` on the outermost boolean expression around the
/// cursor that stands where a negation fits, as jdtls finds it: an
/// operand, a condition, an argument, a returned or assigned value.
pub(super) fn invert_conditions(
    snapshot: &Snapshot,
    file: &FileView,
    path: &[&Syn],
) -> Option<Action> {
    let mut found: Option<&Syn> = None;
    for index in (0..path.len()).rev() {
        let node = path[index];
        // An argument's list is no node of JDT's: the call is next.
        if node.kind == "argument_list" || is_condition_parentheses(path, index) {
            continue;
        }
        if !is_expression(node) {
            break;
        }
        // Past the parentheses around it; a condition's own are syntax.
        let mut at = index;
        while at > 0
            && path[at - 1].kind == "parenthesized_expression"
            && !is_condition_parentheses(path, at - 1)
        {
            at -= 1;
        }
        let expression = path[at];
        let parent = at.checked_sub(1).map(|parent| path[parent]);
        let parent = parent.map(|parent| {
            if is_condition_parentheses(path, at - 1) {
                path[at - 2]
            } else {
                parent
            }
        });
        if negatable_place(expression, parent) && is_boolean(snapshot, file, expression) {
            found = Some(expression);
        }
    }
    let found = found?;
    Some(document(
        file,
        "Invert conditions",
        REFACTOR,
        vec![Edit {
            start: found.start,
            end: found.end,
            text: inverted(found),
        }],
        Form::Document,
    ))
}

/// `Invert equals` on `a.equals(b)` (or `equalsIgnoreCase`), the cursor on
/// the call or a node right below it: `b.equals(a)`.
pub(super) fn invert_equals(snapshot: &Snapshot, file: &FileView, path: &[&Syn]) -> Option<Action> {
    let last = path.len().checked_sub(1)?;
    let call = if path[last].kind == "method_invocation" {
        path[last]
    } else {
        // The node's parent as JDT sees it: an argument's is the call.
        let mut index = last.checked_sub(1)?;
        if path[index].kind == "argument_list" {
            index = index.checked_sub(1)?;
        }
        path[index]
    };
    if call.kind != "method_invocation" {
        return None;
    }
    let name = call.child("name")?;
    if !matches!(name.text.as_str(), "equals" | "equalsIgnoreCase") {
        return None;
    }
    let arguments: Vec<&Syn> = call
        .child("arguments")?
        .children
        .iter()
        .filter(|child| {
            !matches!(child.kind.as_str(), "(" | ")" | ",") && !child.kind.ends_with("comment")
        })
        .collect();
    let [right] = arguments.as_slice() else {
        return None;
    };
    // Not with `null` or a primitive value as the argument.
    let primitive = |written: &str| {
        matches!(
            written,
            "int" | "long" | "short" | "byte" | "char" | "float" | "double" | "boolean"
        )
    };
    let not_an_object = match right.kind.as_str() {
        "null_literal"
        | "true"
        | "false"
        | "character_literal"
        | "decimal_integer_literal"
        | "hex_integer_literal"
        | "octal_integer_literal"
        | "binary_integer_literal"
        | "decimal_floating_point_literal"
        | "hex_floating_point_literal" => true,
        "binary_expression" => !is_boolean(snapshot, file, right) && !right.text.contains('"'),
        "identifier" | "field_access" | "method_invocation" | "array_access" => snapshot
            .type_of_expression(right, file)
            .is_some_and(|written| written.dimensions == 0 && primitive(&written.name)),
        _ => false,
    } || (right.kind == "binary_expression"
        && is_boolean(snapshot, file, right));
    if not_an_object {
        return None;
    }
    let left = call
        .child("object")
        .map_or("this", |object| object.text.as_str());
    let right_text = if matches!(
        right.kind.as_str(),
        "identifier"
            | "field_access"
            | "method_invocation"
            | "string_literal"
            | "this"
            | "parenthesized_expression"
    ) {
        right.text.clone()
    } else {
        format!("({})", right.text)
    };
    // jdtls swaps the two operands with two edits and sends them as one, from
    // the receiver to the end of the argument.
    let edits = match call.child("object") {
        Some(object) => covering(
            file,
            vec![
                Edit {
                    start: object.start,
                    end: object.end,
                    text: right_text,
                },
                Edit {
                    start: right.start,
                    end: right.end,
                    text: left.to_owned(),
                },
            ],
        ),
        None => vec![Edit {
            start: call.start,
            end: call.end,
            text: format!("{right_text}.{}({left})", name.text),
        }],
    };
    Some(document(
        file,
        "Invert equals",
        QUICK_ASSIST,
        edits,
        Form::DocumentBare,
    ))
}

/// The parentheses an `if`, `while` or `do` writes its condition in, which
/// are not an expression of their own in JDT's tree.
fn is_condition_parentheses(path: &[&Syn], index: usize) -> bool {
    path[index].kind == "parenthesized_expression"
        && index > 0
        && matches!(
            path[index - 1].kind.as_str(),
            "if_statement"
                | "while_statement"
                | "do_statement"
                | "switch_expression"
                | "switch_statement"
                | "synchronized_statement"
        )
}

pub(super) fn is_expression(node: &Syn) -> bool {
    node.kind.ends_with("_expression")
        || node.kind.ends_with("_literal")
        || matches!(
            node.kind.as_str(),
            "identifier"
                | "field_access"
                | "method_invocation"
                | "array_access"
                | "this"
                | "true"
                | "false"
                | "null_literal"
                | "method_reference"
        )
}

/// Whether `expression`, below `parent`, is where JDT negates one.
fn negatable_place(expression: &Syn, parent: Option<&Syn>) -> bool {
    let Some(parent) = parent else {
        return false;
    };
    let is_field = |field: &str| {
        parent
            .child(field)
            .is_some_and(|child| std::ptr::eq(child, expression))
    };
    match parent.kind.as_str() {
        "binary_expression" | "argument_list" | "return_statement" | "assert_statement"
        | "if_statement" | "while_statement" | "do_statement" => true,
        "assignment_expression" => is_field("right"),
        "for_statement" => is_field("condition"),
        "ternary_expression" => is_field("condition"),
        "unary_expression" => true,
        _ => false,
    }
}

/// Whether an expression is a `boolean` or a `Boolean`.
fn is_boolean(snapshot: &Snapshot, file: &FileView, expression: &Syn) -> bool {
    match expression.kind.as_str() {
        "true" | "false" | "instanceof_expression" => true,
        "binary_expression" => expression.child("operator").is_some_and(|operator| {
            matches!(
                operator.kind.as_str(),
                "&&" | "||" | "==" | "!=" | "<" | "<=" | ">" | ">="
            ) || (matches!(operator.kind.as_str(), "&" | "|" | "^")
                && expression
                    .child("left")
                    .is_some_and(|left| is_boolean(snapshot, file, left)))
        }),
        "unary_expression" => expression
            .child("operator")
            .is_some_and(|operator| operator.kind == "!"),
        "parenthesized_expression" => expression
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
            .is_some_and(|inner| is_boolean(snapshot, file, inner)),
        "method_invocation" => snapshot
            .invoked(expression, file)
            .and_then(|method| {
                method
                    .node
                    .child("type")
                    .map(|written| written.text.clone())
            })
            .is_some_and(|written| {
                matches!(
                    written.as_str(),
                    "boolean" | "Boolean" | "java.lang.Boolean"
                )
            }),
        "identifier" | "field_access" | "ternary_expression" | "array_access"
        | "cast_expression" => {
            snapshot
                .type_of_expression(expression, file)
                .is_some_and(|written| {
                    written.dimensions == 0
                        && matches!(written.name.as_str(), "boolean" | "Boolean")
                })
        }
        _ => false,
    }
}

/// `expression` negated, as JDT inverts a condition.
fn inverted(expression: &Syn) -> String {
    match expression.kind.as_str() {
        "binary_expression" => {
            let (Some(left), Some(right)) = (expression.child("left"), expression.child("right"))
            else {
                return format!("!({})", expression.text);
            };
            let operator = expression
                .child("operator")
                .map_or("", |operator| operator.kind.as_str());
            match operator {
                "&&" => format!("{} || {}", inverted(left), inverted(right)),
                "||" => format!(
                    "{} && {}",
                    grouped(&inverted(left), left),
                    grouped(&inverted(right), right)
                ),
                "==" => format!("{} != {}", left.text, right.text),
                "!=" => format!("{} == {}", left.text, right.text),
                "<" => format!("{} >= {}", left.text, right.text),
                "<=" => format!("{} > {}", left.text, right.text),
                ">" => format!("{} <= {}", left.text, right.text),
                ">=" => format!("{} < {}", left.text, right.text),
                _ => format!("!({})", expression.text),
            }
        }
        "unary_expression"
            if expression
                .child("operator")
                .is_some_and(|operator| operator.kind == "!") =>
        {
            expression.child("operand").map_or_else(
                || expression.text.clone(),
                |operand| unparenthesized(operand).to_owned(),
            )
        }
        "parenthesized_expression" => {
            let inner = expression
                .children
                .iter()
                .find(|child| !matches!(child.kind.as_str(), "(" | ")"));
            inner.map_or_else(
                || format!("!{}", expression.text),
                |inner| format!("({})", inverted(inner)),
            )
        }
        "true" => "false".to_owned(),
        "false" => "true".to_owned(),
        _ => format!("!{}", expression.text),
    }
}

/// An `||` inverted inside an `&&` keeps its own parentheses.
fn grouped(inverted: &str, original: &Syn) -> String {
    let is_or_of_and = original.kind == "binary_expression"
        && original
            .child("operator")
            .is_some_and(|operator| operator.kind == "&&");
    if is_or_of_and {
        format!("({inverted})")
    } else {
        inverted.to_owned()
    }
}

fn unparenthesized(expression: &Syn) -> &str {
    if expression.kind == "parenthesized_expression" {
        let text = expression.text.trim();
        return text
            .strip_prefix('(')
            .and_then(|text| text.strip_suffix(')'))
            .unwrap_or(text);
    }
    &expression.text
}
