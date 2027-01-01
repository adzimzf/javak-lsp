use super::*;
use crate::parser::Position;

/// The text after `edits` are applied. Test text is ASCII, so a column is a
/// byte.
fn apply(text: &str, edits: &[Edit]) -> String {
    let starts: Vec<usize> = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let offset = |position: &Position| starts[position.line as usize] + position.column as usize;
    let mut result = text.to_owned();
    for edit in edits.iter().rev() {
        result.replace_range(offset(&edit.start)..offset(&edit.end), &edit.text);
    }
    result
}

fn formatted(text: &str) -> String {
    apply(text, &format(text, 120, 4))
}

/// Like `formatted`, with the longest line set to `max_columns`.
fn formatted_within(text: &str, max_columns: usize) -> String {
    apply(text, &format(text, max_columns, 4))
}

/// Like `formatted`, with one indent level of `indent` spaces.
fn formatted_with_indent(text: &str, indent: usize) -> String {
    apply(text, &format(text, 120, indent))
}

#[test]
fn blank_line_after_package_and_last_import() {
    let text = "package a\nimport b.C\nimport b.D\nclass E\n";
    assert_eq!(
        formatted(text),
        "package a\n\nimport b.C\nimport b.D\n\nclass E\n"
    );
}

#[test]
fn blank_lines_above_two_are_cut_to_two() {
    let text = "class A {\n    fun f() = 1\n\n\n\n    val x = 2\n}\n";
    assert_eq!(
        formatted(text),
        "class A {\n    fun f() = 1\n\n\n    val x = 2\n}\n"
    );
}

#[test]
fn blank_line_after_a_declaration_with_a_body() {
    let text = "class A {\n}\nfun f() = 1\n";
    assert_eq!(formatted(text), "class A {\n}\n\nfun f() = 1\n");
}

#[test]
fn no_blank_line_after_a_one_line_declaration() {
    let text = "fun one() = 1\nclass Two {\n    val value = 2\n}\n";
    assert_eq!(formatted(text), text);
}

#[test]
fn one_line_function_body_breaks() {
    assert_eq!(
        formatted("package a\n\nfun run(){println(1)}\n"),
        "package a\n\nfun run() {\n    println(1)\n}\n"
    );
}

#[test]
fn one_line_nested_if_body_breaks() {
    assert_eq!(
        formatted("fun check(n:Int){if(n>0){println(n)}}\n"),
        "fun check(n: Int) {\n    if (n > 0) {\n        println(n)\n    }\n}\n"
    );
}

#[test]
fn lambda_is_not_broken() {
    let text = "fun run() {\n    list.forEach { println(it) }\n}\n";
    assert_eq!(formatted(text), text);
}

#[test]
fn syntax_error_is_left_alone() {
    let text = "class A {\n}\nfun f( =\n";
    assert!(format(text, 120, 4).is_empty());
}

/// A one-line function whose head is `fun run(): Int = ` and whose body is
/// `x` repeated so the line is `columns` characters long.
fn expression_body(columns: usize) -> (String, String) {
    let head = "fun run(): Int = ";
    let body = "x".repeat(columns - head.len());
    (format!("{head}{body}"), body)
}

#[test]
fn expression_body_at_120_columns_stays() {
    let (line, _) = expression_body(120);
    assert_eq!(line.chars().count(), 120);
    assert_eq!(formatted(&format!("{line}\n")), format!("{line}\n"));
}

#[test]
fn expression_body_over_120_columns_breaks_after_equals() {
    let (line, body) = expression_body(121);
    assert_eq!(line.chars().count(), 121);
    assert_eq!(
        formatted(&format!("{line}\n")),
        format!("fun run(): Int =\n    {body}\n")
    );
}

#[test]
fn expression_body_break_indents_past_the_declaration() {
    let (line, body) = expression_body(121);
    let text = format!("class A {{\n    {line}\n}}\n");
    assert_eq!(
        formatted(&text),
        format!("class A {{\n    fun run(): Int =\n        {body}\n}}\n")
    );
}

#[test]
fn expression_body_uses_the_given_limit() {
    let (line, _) = expression_body(140);
    assert_eq!(
        formatted_within(&format!("{line}\n"), 140),
        format!("{line}\n")
    );
    let (line, body) = expression_body(141);
    assert_eq!(
        formatted_within(&format!("{line}\n"), 140),
        format!("fun run(): Int =\n    {body}\n")
    );
}

#[test]
fn expression_body_is_not_broken_when_no_limit_is_set() {
    let (line, _) = expression_body(300);
    assert_eq!(
        formatted_within(&format!("{line}\n"), usize::MAX),
        format!("{line}\n")
    );
}

#[test]
fn long_line_that_already_ends_in_equals_is_left_alone() {
    let name = "r".repeat(130);
    let text = format!("fun {name}(): Int =\n    1\n");
    assert_eq!(formatted(&text), text);
}

#[test]
fn one_line_class_body_breaks() {
    assert_eq!(
        formatted("class Box{val size:Int=0}\n"),
        "class Box {\n    val size: Int = 0\n}\n"
    );
}

#[test]
fn missing_member_separator_with_another_syntax_error_is_left_alone() {
    let text = "class Box{val size:Int=0}\nfun f( =\n";
    assert!(format(text, 120, 4).is_empty());
}

#[test]
fn indents_each_level_by_the_indent_size() {
    let text = "class A {\n    fun f() {\n        val x = 1\n    }\n}\n";
    assert_eq!(
        formatted_with_indent(text, 2),
        "class A {\n  fun f() {\n    val x = 1\n  }\n}\n"
    );
}

#[test]
fn four_spaces_indent_size_keeps_the_four_space_layout() {
    let text = "class A {\n  fun f() {\n    val x = 1\n  }\n}\n";
    assert_eq!(
        formatted_with_indent(text, 4),
        "class A {\n    fun f() {\n        val x = 1\n    }\n}\n"
    );
}

#[test]
fn expression_body_break_uses_the_indent_size() {
    let (line, body) = expression_body(121);
    assert_eq!(
        apply(&format!("{line}\n"), &format(&format!("{line}\n"), 120, 2)),
        format!("fun run(): Int =\n  {body}\n")
    );
}

#[test]
fn expression_body_break_inside_a_class_uses_the_indent_size() {
    let (line, body) = expression_body(121);
    let text = format!("class A {{\n    {line}\n}}\n");
    assert_eq!(
        apply(&text, &format(&text, 120, 2)),
        format!("class A {{\n  fun run(): Int =\n    {body}\n}}\n")
    );
}

#[test]
fn blank_after_a_multi_line_when_entry() {
    let text = "fun f(n: Int) {\n    when (n) {\n        1 -> println(\n            1)\n        2 -> println(2)\n    }\n}\n";
    assert_eq!(
        formatted(text),
        "fun f(n: Int) {\n    when (n) {\n        1 -> println(\n            1)\n\n        2 -> println(2)\n    }\n}\n"
    );
}

#[test]
fn no_blank_after_a_single_line_when_entry() {
    let text = "fun f(n: Int) {\n    when (n) {\n        1 -> println(1)\n        2 -> println(\n            2)\n    }\n}\n";
    assert_eq!(formatted(text), text);
}

#[test]
fn no_blank_between_single_line_when_entries() {
    let text = "fun f(n: Int) {\n    when (n) {\n        1 -> println(1)\n        2 -> println(2)\n    }\n}\n";
    assert_eq!(formatted(text), text);
}

#[test]
fn blank_after_a_when_entry_with_a_multi_line_condition() {
    let text = "fun f(n: Int) {\n    when (n) {\n        1 ||\n        2 -> println(1)\n        else -> println(2)\n    }\n}\n";
    assert_eq!(
        formatted(text),
        "fun f(n: Int) {\n    when (n) {\n        1 ||\n        2 -> println(1)\n\n        else -> println(2)\n    }\n}\n"
    );
}

#[test]
fn blank_before_else_after_a_multi_line_entry() {
    let text = "fun f(n: Int) {\n    when (n) {\n        1 -> println(\n            1)\n        else -> println(2)\n    }\n}\n";
    assert_eq!(
        formatted(text),
        "fun f(n: Int) {\n    when (n) {\n        1 -> println(\n            1)\n\n        else -> println(2)\n    }\n}\n"
    );
}

#[test]
fn comment_between_when_entries_gives_no_blank() {
    let own_line = "fun f(n: Int) {\n    when (n) {\n        1 -> println(\n            1)\n        // two\n        2 -> println(2)\n    }\n}\n";
    assert_eq!(formatted(own_line), own_line);
    let trailing = "fun f(n: Int) {\n    when (n) {\n        1 -> println(\n            1) // one\n        2 -> println(2)\n    }\n}\n";
    assert_eq!(formatted(trailing), trailing);
}

#[test]
fn blank_after_a_multi_line_expression_function_before_a_declaration() {
    assert_eq!(
        formatted("fun a(): Int =\n    1\nfun b() = 2\nval c = 3\n"),
        "fun a(): Int =\n    1\n\nfun b() = 2\nval c = 3\n"
    );
}

#[test]
fn no_blank_after_a_multi_line_property() {
    let text = "val a =\n    1\nfun b() = 2\n";
    assert_eq!(formatted(text), text);
}

#[test]
fn no_blank_after_an_annotated_one_line_function() {
    let text = "@Suppress(\"x\")\nfun a() = 1\nfun b() = 2\n";
    assert_eq!(formatted(text), text);
}

#[test]
fn blank_after_a_wrapped_function_before_an_indented_declaration() {
    let (line, body) = expression_body(121);
    let text = format!("class A {{\n    {line}\n  fun b() = 2\n}}\n");
    assert_eq!(
        formatted(&text),
        format!("class A {{\n    fun run(): Int =\n        {body}\n\n    fun b() = 2\n}}\n")
    );
}

#[test]
fn wrapped_function_keeps_a_blank_line_that_follows_it() {
    let (line, body) = expression_body(121);
    let text = format!("class A {{\n    {line}\n\n    fun b() = 2\n}}\n");
    assert_eq!(
        formatted(&text),
        format!("class A {{\n    fun run(): Int =\n        {body}\n\n    fun b() = 2\n}}\n")
    );
}
