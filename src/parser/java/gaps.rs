//! What Eclipse's parser reads and tree-sitter-java's grammar does not,
//! which Eclipse reports as problems of the meaning rather than of the
//! syntax: several patterns in one `case`, a modifier on a pattern
//! variable, a record pattern with dimensions, a call of `this(…)` outside
//! a constructor.
//!
//! The grammar answers each with an `ERROR` node beside the nodes it did
//! place. They are put together here in the shape the grammar gives the
//! same construct written validly, so that the rules over the tree can say
//! what Eclipse says; [`super::errors`] leaves the same text out of its
//! syntax errors. A tree with no `ERROR` in it is never walked.

use crate::parser::{Position, Syn};

/// The modifiers that tree-sitter reads as a type, where one is written on
/// a pattern variable.
const MODIFIER_TYPES: &[&str] = &["static"];

/// Puts each construct the grammar split into the node it would be.
pub fn repair(tree: &mut Syn) {
    for child in &mut tree.children {
        repair(child);
    }
    if tree.kind == "switch_label" {
        flatten_patterns(tree);
    }
    let mut at = 0;
    while at < tree.children.len() {
        if modified_pattern(tree, at)
            || dimensioned_record_pattern(tree, at)
            || misplaced_constructor_call(tree, at)
            || annotated_spread(tree, at)
        {
            continue;
        }
        at += 1;
    }
}

/// `case A a, B b`: the patterns and the comma the grammar wrapped in an
/// error are the label's own.
fn flatten_patterns(label: &mut Syn) {
    let wraps = |child: &Syn| {
        child.kind == "ERROR"
            && child.children.iter().any(|inner| inner.kind == "pattern")
            && child
                .children
                .iter()
                .all(|inner| matches!(inner.kind.as_str(), "pattern" | ","))
    };
    if !label.children.iter().any(wraps) {
        return;
    }
    let children = std::mem::take(&mut label.children);
    for child in children {
        if wraps(&child) {
            label.children.extend(child.children);
        } else {
            label.children.push(child);
        }
    }
}

fn joined(children: &[Syn]) -> String {
    children
        .iter()
        .map(|child| child.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
}

/// `o instanceof static String s`: the grammar reads `static` as the type,
/// `String` as the name and leaves `s` in an error.
fn modified_pattern(parent: &mut Syn, at: usize) -> bool {
    let [test, error, ..] = &parent.children[at..] else {
        return false;
    };
    let broken = test.kind == "instanceof_expression"
        && error.kind == "ERROR"
        && matches!(error.children.as_slice(), [only] if only.kind == "identifier")
        && test.child("right").is_some_and(|right| {
            right.kind == "type_identifier" && MODIFIER_TYPES.contains(&right.text.as_str())
        })
        && test.child("name").is_some();
    if !broken {
        return false;
    }
    let error = parent.children.remove(at + 1);
    let test = &mut parent.children[at];
    let Some(name) = error.children.into_iter().next() else {
        return false;
    };
    let mut modifier = None;
    let mut children = Vec::new();
    for mut child in std::mem::take(&mut test.children) {
        match child.field.as_deref() {
            Some("right") => {
                child.field = None;
                child.kind = child.text.clone();
                modifier = Some(child);
            }
            Some("name") => {
                child.kind = "type_identifier".to_owned();
                child.field = Some("right".to_owned());
                if let Some(modifier) = modifier.take() {
                    children.push(modifier);
                }
                children.push(child);
            }
            _ => children.push(child),
        }
    }
    let mut name = name;
    name.field = Some("name".to_owned());
    test.end = name.end;
    children.push(name);
    test.text = joined(&children);
    test.children = children;
    true
}

/// `o instanceof R[] (int a)`: the grammar closes the condition without its
/// `)` after `R[]` and leaves `(int a))` in an error.
fn dimensioned_record_pattern(parent: &mut Syn, at: usize) -> bool {
    let [paren, error, ..] = &parent.children[at..] else {
        return false;
    };
    let broken = paren.kind == "parenthesized_expression"
        && paren
            .children
            .last()
            .is_some_and(|close| close.kind == ")" && close.start == close.end)
        && error.kind == "ERROR"
        && matches!(error.children.as_slice(), [parameters, close] if parameters.kind == "formal_parameters" && close.kind == ")")
        && paren.children.iter().rev().nth(1).is_some_and(|test| {
            test.kind == "instanceof_expression"
                && test
                    .child("right")
                    .is_some_and(|right| right.kind == "array_type")
        });
    if !broken {
        return false;
    }
    let error = parent.children.remove(at + 1);
    let paren = &mut parent.children[at];
    let mut pieces = error.children.into_iter();
    let (Some(mut parameters), Some(close)) = (pieces.next(), pieces.next()) else {
        return false;
    };
    paren.children.pop();
    let Some(test) = paren.children.last_mut() else {
        return false;
    };
    let Some(mut dimensioned) = test.children.pop() else {
        return false;
    };
    dimensioned.field = None;
    for component in &mut parameters.children {
        if component.kind == "formal_parameter" {
            component.kind = "record_pattern_component".to_owned();
        }
    }
    parameters.kind = "record_pattern_body".to_owned();
    parameters.field = None;
    let pattern = Syn {
        kind: "record_pattern".to_owned(),
        field: Some("pattern".to_owned()),
        text: format!("{} {}", dimensioned.text, parameters.text),
        start: dimensioned.start,
        end: parameters.end,
        children: vec![dimensioned, parameters],
    };
    test.end = pattern.end;
    test.children.push(pattern);
    test.text = joined(&test.children);
    paren.end = close.end;
    paren.children.push(close);
    paren.text = joined(&paren.children);
    true
}

/// `this(1);` in a method: the grammar leaves `this` in an error and reads
/// `(1);` as a statement of its own.
fn misplaced_constructor_call(parent: &mut Syn, at: usize) -> bool {
    let [error, statement, ..] = &parent.children[at..] else {
        return false;
    };
    let broken = error.kind == "ERROR"
        && matches!(error.children.as_slice(), [only] if matches!(only.kind.as_str(), "this" | "super"))
        && statement.kind == "expression_statement"
        && statement.start == error.end
        && statement
            .children
            .first()
            .is_some_and(|first| first.kind == "parenthesized_expression")
        && statement
            .children
            .last()
            .is_some_and(|last| last.kind == ";");
    if !broken {
        return false;
    }
    let statement = parent.children.remove(at + 1);
    let error = parent.children.remove(at);
    let mut children = Vec::new();
    for mut keyword in error.children {
        keyword.field = Some("constructor".to_owned());
        children.push(keyword);
    }
    for mut piece in statement.children {
        if piece.kind == "parenthesized_expression" {
            piece.kind = "argument_list".to_owned();
            piece.field = Some("arguments".to_owned());
        }
        children.push(piece);
    }
    let call = Syn {
        kind: "explicit_constructor_invocation".to_owned(),
        field: None,
        text: joined(&children),
        start: error.start,
        end: statement.end,
        children,
    };
    parent.children.insert(at, call);
    true
}

/// `Object @Ann ... args`: the grammar cannot place an annotation between
/// the type and `...`, so it leaves an error with the type, a marker
/// annotation that swallows `... args`, and the name inside that annotation.
/// They are put together in the shape the grammar gives the same parameter
/// written without the annotation, and the annotation keeps its name.
// JLS 8.4.1: VariableArityParameter: {VariableModifier} UnannType {Annotation} ... Identifier
fn annotated_spread(parent: &mut Syn, at: usize) -> bool {
    if parent.kind != "formal_parameters" {
        return false;
    }
    let Some(error) = parent.children.get(at).filter(|child| child.kind == "ERROR") else {
        return false;
    };
    let Some(spread) = annotated_spread_of(error) else {
        return false;
    };
    let comma = error.children.first().filter(|child| child.kind == ",");
    let replacement: Vec<Syn> = comma.cloned().into_iter().chain([spread]).collect();
    parent.children.splice(at..=at, replacement);
    true
}

/// The spread parameter of an error that holds `[,] [modifiers] type
/// annotation ... name`, or `None` when it holds anything else.
fn annotated_spread_of(error: &Syn) -> Option<Syn> {
    let dots = error.text.find("...")?;
    let dots_start = position_after(error.start, &error.text[..dots]);
    let dots_end = position_after(dots_start, "...");
    let after_dots = &error.text[dots + 3..];
    let name = after_dots.trim();
    let gap = after_dots.len() - after_dots.trim_start().len();
    let name_start = position_after(dots_end, &after_dots[..gap]);
    if !is_dotted_name(name)
        || name.contains('.')
        || position_after(name_start, name) != error.end
    {
        return None;
    }
    let mut modifiers = None;
    let mut written = None;
    let mut annotation = None;
    for child in error.children.iter().filter(|child| child.kind != ",") {
        let is_annotation = matches!(child.kind.as_str(), "marker_annotation" | "annotation");
        if annotation.is_some() || child.kind == "ERROR" {
            return None;
        }
        if child.kind == "modifiers" && written.is_none() {
            modifiers = Some(child);
        } else if is_annotation && child.text.contains("...") && written.is_some() {
            annotation = Some(child);
        } else if !is_annotation && child.start < dots_start && written.is_none() {
            written = Some(child);
        } else {
            return None;
        }
    }
    let (written, annotation) = (written?, annotation?);
    let lead = error.text.len() - error.text.trim_start_matches([',', ' ', '\t', '\n', '\r']).len();
    let mut children: Vec<Syn> = modifiers.cloned().into_iter().collect();
    children.extend([
        written.clone(),
        marker_annotation(annotation)?,
        Syn {
            kind: "...".to_owned(),
            field: None,
            text: "...".to_owned(),
            start: dots_start,
            end: dots_end,
            children: Vec::new(),
        },
        Syn {
            kind: "variable_declarator".to_owned(),
            field: None,
            text: name.to_owned(),
            start: name_start,
            end: error.end,
            children: vec![identifier(name, Some("name"), name_start)],
        },
    ]);
    Some(Syn {
        kind: "spread_parameter".to_owned(),
        field: None,
        text: error.text[lead..].to_owned(),
        start: position_after(error.start, &error.text[..lead]),
        end: error.end,
        children,
    })
}

/// The annotation before the `...` of `annotation`'s text (`@Ann` or
/// `@p.Ann`) as a marker annotation with its name.
fn marker_annotation(annotation: &Syn) -> Option<Syn> {
    let before = &annotation.text[..annotation.text.find("...")?];
    let written = before.trim_end();
    let name = written.strip_prefix('@')?;
    if !is_dotted_name(name) {
        return None;
    }
    let at = Syn {
        kind: "@".to_owned(),
        field: None,
        text: "@".to_owned(),
        start: annotation.start,
        end: position_after(annotation.start, "@"),
        children: Vec::new(),
    };
    let mut parts = name.split('.');
    let mut node = identifier(parts.next()?, None, at.end);
    for part in parts {
        let dot = Syn {
            kind: ".".to_owned(),
            field: None,
            text: ".".to_owned(),
            start: node.end,
            end: position_after(node.end, "."),
            children: Vec::new(),
        };
        let last = identifier(part, None, dot.end);
        let scoped = Syn {
            kind: "scoped_identifier".to_owned(),
            field: None,
            text: format!("{}.{part}", node.text),
            start: node.start,
            end: last.end,
            children: vec![
                Syn { field: Some("scope".to_owned()), ..node },
                dot,
                last,
            ],
        };
        node = scoped;
    }
    node.field = Some("name".to_owned());
    Some(Syn {
        kind: "marker_annotation".to_owned(),
        field: None,
        text: written.to_owned(),
        start: annotation.start,
        end: node.end,
        children: vec![at, node],
    })
}

fn identifier(name: &str, field: Option<&str>, start: Position) -> Syn {
    Syn {
        kind: "identifier".to_owned(),
        field: field.map(str::to_owned),
        text: name.to_owned(),
        start,
        end: position_after(start, name),
        children: Vec::new(),
    }
}

/// `text` as a name or a dotted name, such as `p.Ann`.
fn is_dotted_name(text: &str) -> bool {
    !text.is_empty()
        && text.split('.').all(|part| {
            !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
        })
}

/// The position after `text` written at `start`, columns in UTF-16 units.
fn position_after(start: Position, text: &str) -> Position {
    let mut at = start;
    for character in text.chars() {
        if character == '\n' {
            at.line += 1;
            at.column = 0;
        } else {
            at.column += character.len_utf16() as u32;
        }
    }
    at
}

#[cfg(test)]
mod tests {
    use crate::language::Language;
    use crate::parser::{Syn, syntax};

    fn kinds_of(text: &str) -> Syn {
        syntax(Language::Java).tree(text)
    }

    fn has(tree: &Syn, kind: &str) -> bool {
        tree.walk().into_iter().any(|node| node.kind == kind)
    }

    #[test]
    fn several_patterns_of_a_case_are_the_label_own() {
        let tree = kinds_of(
            "class A { void f(Object o) { switch (o) { case String s, Integer i -> {} default -> {} } } }",
        );
        assert!(!has(&tree, "ERROR"));
        let label = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "switch_label")
            .expect("a label");
        assert_eq!(
            label
                .children
                .iter()
                .filter(|child| child.kind == "pattern")
                .count(),
            2
        );
    }

    #[test]
    fn a_modifier_of_a_pattern_variable_is_one_of_the_test() {
        let tree =
            kinds_of("class A { void f(Object o) { if (o instanceof static String s) { } } }");
        assert!(!has(&tree, "ERROR"));
        let test = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "instanceof_expression")
            .expect("a test");
        assert!(test.children.iter().any(|child| child.kind == "static"));
        assert_eq!(
            test.child("right").map(|right| right.text.as_str()),
            Some("String")
        );
        assert_eq!(test.child("name").map(|name| name.text.as_str()), Some("s"));
    }

    #[test]
    fn a_record_pattern_with_dimensions_keeps_its_array_type() {
        let tree = kinds_of(
            "class A { record R(int a) {} void f(Object o) { if (o instanceof R[] (int a)) { } } }",
        );
        assert!(!has(&tree, "ERROR"));
        let pattern = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "record_pattern")
            .expect("a pattern");
        assert_eq!(
            pattern.children.first().map(|first| first.kind.as_str()),
            Some("array_type")
        );
        assert!(has(pattern, "record_pattern_component"));
    }

    #[test]
    fn a_constructor_call_in_a_method_is_an_invocation() {
        let tree = kinds_of("class A { A(int a) {} void f() { this(1); } }");
        assert!(!has(&tree, "ERROR"));
        let call = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "explicit_constructor_invocation")
            .expect("a call");
        assert_eq!((call.start.column, call.end.column), (33, 41));
    }

    #[test]
    fn a_tree_without_errors_is_left_as_parsed() {
        let tree =
            kinds_of("class A { void f(Object o) { if (o instanceof final String s) { } } }");
        assert!(!has(&tree, "ERROR"));
        assert!(!has(&tree, "static"));
    }

    #[test]
    fn an_annotation_between_the_type_and_dots_keeps_the_spread_parameter() {
        // JLS 8.4.1: {Annotation} between UnannType and `...`.
        let tree = kinds_of("class A { void f(int x, Object @Ann ... args) {} }");
        assert!(!has(&tree, "ERROR"));
        let spread = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "spread_parameter")
            .expect("a spread parameter");
        assert_eq!((spread.start.column, spread.end.column), (24, 44));
        let kinds: Vec<&str> = spread.children.iter().map(|child| child.kind.as_str()).collect();
        assert_eq!(kinds, ["type_identifier", "marker_annotation", "...", "variable_declarator"]);
        let name = spread.children[3].first("identifier").expect("a name");
        assert_eq!((name.text.as_str(), name.start.column), ("args", 40));
    }

    #[test]
    fn a_qualified_annotation_and_a_modifier_stay_in_the_parameter() {
        let tree = kinds_of("class A { void f(final Object @p.Ann ... args) {} }");
        assert!(!has(&tree, "ERROR"));
        let spread = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "spread_parameter")
            .expect("a spread parameter");
        let kinds: Vec<&str> = spread.children.iter().map(|child| child.kind.as_str()).collect();
        assert_eq!(
            kinds,
            ["modifiers", "type_identifier", "marker_annotation", "...", "variable_declarator"]
        );
        let annotation = &spread.children[2];
        assert_eq!(annotation.text, "@p.Ann");
        assert_eq!(annotation.children[1].kind, "scoped_identifier");
        assert_eq!(annotation.children[1].text, "p.Ann");
    }

    #[test]
    fn an_annotated_varargs_with_a_comma_keeps_the_comma_and_the_earlier_parameter() {
        let tree = kinds_of("class A { void f(int x, Object @Ann ... args) {} }");
        let parameters = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "formal_parameters")
            .expect("parameters");
        let kinds: Vec<&str> = parameters
            .children
            .iter()
            .map(|child| child.kind.as_str())
            .collect();
        assert_eq!(kinds, ["(", "formal_parameter", ",", "spread_parameter", ")"]);
    }
}
