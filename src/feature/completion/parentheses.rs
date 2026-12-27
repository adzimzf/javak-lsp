//! Where jdtls begins the expression of a postfix template when the value
//! is written in parentheses (`(new T()).var`).

use crate::parser::{Position, Syn};

/// Where jdtls begins a template on a parenthesized value, and the source
/// from there to the value's end: after the opening parentheses of an
/// expression that starts with a part of its own (`new T()`, a call, an
/// access, an assignment, `a ? b : c`, `a++`; after the operator of a
/// unary and the type of a cast), at the innermost parenthesis of a name,
/// and at the first one of anything else (a literal, `a + b`).
pub(super) fn inside_parentheses(receiver: &Syn) -> Option<(Position, &str)> {
    let operand = |node: &Syn| {
        node.children.iter().position(|child| {
            !matches!(child.kind.as_str(), "(" | ")") && !child.kind.ends_with("comment")
        })
    };
    if receiver.kind != "parenthesized_expression" {
        return None;
    }
    let mut innermost = receiver;
    let mut value = &innermost.children[operand(innermost)?];
    while value.kind == "parenthesized_expression" {
        innermost = value;
        value = &innermost.children[operand(innermost)?];
    }
    let begins = match value.kind.as_str() {
        "identifier" => innermost,
        "object_creation_expression"
        | "method_invocation"
        | "field_access"
        | "array_access"
        | "ternary_expression"
        | "assignment_expression"
        | "update_expression" => value,
        "cast_expression" => value.child("value")?,
        "unary_expression" => value.child("operand")?,
        _ => return None,
    };
    let start = begins.start;
    let within = Position {
        line: start.line - receiver.start.line,
        column: if start.line == receiver.start.line {
            start.column - receiver.start.column
        } else {
            start.column
        },
    };
    let offset = super::java::offset_of(&receiver.text, within)?;
    Some((start, receiver.text[offset..].trim_end()))
}

#[cfg(test)]
mod tests {
    use super::inside_parentheses;
    use crate::language::Language;
    use crate::parser::syntax;

    #[test]
    fn a_template_begins_inside_parentheses_as_jdtls_begins_it() {
        for (value, written) in [
            ("(owner)", None),
            ("((owner))", Some("(owner))")),
            ("(new A(\"\"))", Some("new A(\"\"))")),
            ("((new A()))", Some("new A()))")),
            ("( new A() )", Some("new A() )")),
            ("(make())", Some("make())")),
            ("(a.make())", Some("a.make())")),
            ("(this.self)", Some("this.self)")),
            ("(arr[0])", Some("arr[0])")),
            ("(f ? a : b)", Some("f ? a : b)")),
            ("(a = b)", Some("a = b)")),
            ("(n++)", Some("n++)")),
            ("(-n)", Some("n)")),
            ("((A) value)", Some("value)")),
            ("(n + 1)", None),
            ("(\"a\")", None),
            ("(new int[0])", None),
        ] {
            let text = format!("class A {{\n void a() {{\n  x = {value}.va;\n }}\n}}\n");
            let tree = syntax(Language::Java).tree(&text);
            let receiver = tree
                .walk()
                .into_iter()
                .find(|node| node.kind == "parenthesized_expression")
                .unwrap();
            let found = inside_parentheses(receiver)
                .map(|(_, written)| written)
                .filter(|written| *written != value);
            assert_eq!(found, written, "{value}");
        }
    }
}
