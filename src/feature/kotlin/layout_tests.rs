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
    apply(text, &format(text))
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
    assert!(format(text).is_empty());
}
