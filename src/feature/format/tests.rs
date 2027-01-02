use super::*;

fn formatted(text: &str) -> String {
    formatted_with(text, false)
}

fn formatted_with(text: &str, insert_spaces: bool) -> String {
    let options = Options {
        tab_size: 4,
        insert_spaces,
        max_line_length: 120,
        indent_size: 4,
    };
    let lines = Lines::of(text);
    let mut edits = java(text, options, None);
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.start));
    let mut out = text.to_owned();
    for edit in edits {
        let (start, end) = (lines.offset(edit.start), lines.offset(edit.end));
        out.replace_range(start..end, &edit.text);
    }
    out
}

#[test]
fn lays_out_a_class() {
    assert_eq!(
        formatted("package p   ;\n      public class Baz {  String name;}\n"),
        "package p;\n\npublic class Baz {\n\tString name;\n}\n"
    );
}

#[test]
fn leaves_a_member_that_does_not_parse() {
    assert_eq!(
        formatted("class A {\nint  a=1;\n  void bad(){ int x = ; }\n}\n"),
        "class A {\n\tint a = 1;\n\n\tvoid bad(){ int x = ; }\n}\n"
    );
}

#[test]
fn formats_only_the_lines_a_range_touches() {
    let text = "class R {\n  int  a=1;\n      void m(){int x=1;}\n}\n";
    let options = Options {
        tab_size: 4,
        insert_spaces: false,
        max_line_length: 120,
        indent_size: 4,
    };
    let range = (
        Position { line: 2, column: 0 },
        Position {
            line: 2,
            column: 24,
        },
    );
    let lines = Lines::of(text);
    let mut out = text.to_owned();
    let mut edits = java(text, options, Some(range));
    edits.sort_by_key(|edit| std::cmp::Reverse(edit.start));
    for edit in edits {
        out.replace_range(lines.offset(edit.start)..lines.offset(edit.end), &edit.text);
    }
    assert_eq!(
        out,
        "class R {\n  int  a=1;\n\n\tvoid m() {\n\t\tint x = 1;\n\t}\n}\n"
    );
}

#[test]
fn wraps_a_line_comment_at_eighty_columns() {
    let words: Vec<&str> = std::iter::repeat_n("word", 30).collect();
    let comment = format!("//{}", words.join("  "));
    let laid_out = line_comment(&comment, "", 0);
    assert!(laid_out.lines().all(|line| line.len() <= COMMENT_LENGTH));
    assert!(laid_out.lines().all(|line| line.starts_with("// word")));
}

/// A trailing line comment long enough to wrap, after `code`.
fn trailing_comment(code: &str) -> String {
    let words: Vec<&str> = std::iter::repeat_n("word", 30).collect();
    format!("class A {{\n{code} // {}\n}}\n", words.join(" "))
}

#[test]
fn trailing_comment_wrap_with_tabs_goes_to_the_next_tab_stop() {
    // "//" at column 11 (not a tab stop) -> 3 tabs, column 12.
    let out = formatted(&trailing_comment("\tint a;"));
    assert!(out.lines().nth(2).unwrap().starts_with("\t\t\t// word"));
    // "//" at column 13 -> 4 tabs, column 16.
    let out = formatted(&trailing_comment("\tint abc;"));
    assert!(out.lines().nth(2).unwrap().starts_with("\t\t\t\t// word"));
}

#[test]
fn trailing_comment_wrap_with_tabs_stays_on_a_tab_stop() {
    // "//" at column 12, a tab stop -> 3 tabs, the same column.
    let out = formatted(&trailing_comment("\tint ab;"));
    assert!(out.lines().nth(2).unwrap().starts_with("\t\t\t// word"));
}

#[test]
fn trailing_comment_wrap_with_spaces_goes_to_the_exact_column() {
    // "//" at column 11 -> 11 spaces, no rounding.
    let out = formatted_with(&trailing_comment("    int a;"), true);
    assert!(out.lines().nth(2).unwrap().starts_with(&format!("{}// word", " ".repeat(11))));
    // "//" at column 13 -> 13 spaces.
    let out = formatted_with(&trailing_comment("    int abc;"), true);
    assert!(out.lines().nth(2).unwrap().starts_with(&format!("{}// word", " ".repeat(13))));
}

/// An annotation on a field, so that a wrapped line has the indent of a member.
fn annotated(annotation: &str) -> String {
    format!("class A {{\n\t{annotation}\n\tint f;\n}}\n")
}

#[test]
fn annotation_arguments_do_not_keep_a_line_break_after_a_comma() {
    assert_eq!(
        formatted(&annotated("@Q(value = \"a\" +\n\t\t\t\"b\",\n\t\t\td = true)")),
        annotated("@Q(value = \"a\" +\n\t\t\t\"b\", d = true)")
    );
}

#[test]
fn annotation_arguments_do_not_keep_a_line_break_after_the_open_paren() {
    assert_eq!(
        formatted(&annotated("@Q(\n\t\t\tvalue = \"a\", b = 1\n\t)")),
        annotated("@Q(value = \"a\", b = 1)")
    );
}

#[test]
fn annotation_array_value_keeps_its_line_break_inside_the_braces() {
    assert_eq!(
        formatted(&annotated("@Q(value = { \"a\",\n\t\t\t\"b\" },\n\t\t\td = true)")),
        annotated("@Q(value = { \"a\",\n\t\t\t\"b\" }, d = true)")
    );
}

#[test]
fn nested_annotation_arguments_do_not_keep_a_line_break() {
    assert_eq!(
        formatted(&annotated("@Q(value = @R(a = 1,\n\t\t\tb = 2),\n\t\t\tc = 3)")),
        annotated("@Q(value = @R(a = 1, b = 2), c = 3)")
    );
}

#[test]
fn annotation_arguments_too_long_without_a_wrap_point_are_left_as_they_are() {
    let long = format!("\"{}\"", "a".repeat(64));
    let text = annotated(&format!("@Q(value = {long}, second = {long}, n = true)"));
    assert_eq!(formatted(&text), text);
}

#[test]
fn annotation_too_long_wraps_before_the_last_plus_that_fits() {
    let long = format!("\"{}\"", "a".repeat(64));
    assert_eq!(
        formatted(&annotated(&format!(
            "@Q(value = {long} + X + \"aaaaaaaaaaaaaaaa\", nativeQuery = true)"
        ))),
        annotated(&format!(
            "@Q(value = {long} + X\n\t\t\t+ \"aaaaaaaaaaaaaaaa\", nativeQuery = true)"
        ))
    );
}

#[test]
fn annotation_line_comment_keeps_its_line_break() {
    let text = annotated("@Q(value = 1, // why\n\t\t\tc = 3)");
    assert_eq!(formatted(&text), text);
}

/// A statement in a method body, so that a wrapped line has the indent of a statement.
fn in_method(statement: &str) -> String {
    format!("class A {{\n\tvoid m() {{\n\t\t{statement}\n\t}}\n}}\n")
}

#[test]
fn outer_wrap_before_an_argument_after_a_wrapped_argument_in_a_field() {
    assert_eq!(
        formatted("class A {\n\tB t = new C<>(\n\t\t\t\"a\" +\n\t\t\t\t\t\"b\", String.class);\n}\n"),
        "class A {\n\tB t = new C<>(\n\t\t\t\"a\" +\n\t\t\t\t\t\"b\",\n\t\t\tString.class);\n}\n"
    );
}

#[test]
fn outer_wrap_before_the_second_argument_after_a_wrapped_argument() {
    assert_eq!(
        formatted(&in_method("foo(\n\t\t\t\ta +\n\t\t\t\t\t\tb, c, d);")),
        in_method("foo(\n\t\t\t\ta +\n\t\t\t\t\t\tb,\n\t\t\t\tc, d);")
    );
}

#[test]
fn outer_wrap_before_an_argument_after_a_nested_wrapped_call() {
    assert_eq!(
        formatted(&in_method("foo(\n\t\t\t\tbar(a,\n\t\t\t\t\t\tb), c).baz().qux();")),
        in_method("foo(\n\t\t\t\tbar(a,\n\t\t\t\t\t\tb),\n\t\t\t\tc).baz().qux();")
    );
}

#[test]
fn outer_wrap_before_a_chain_dot_after_a_wrapped_receiver() {
    assert_eq!(
        formatted(&in_method("foo(a)\n\t\t\t\t.bar(b +\n\t\t\t\t\t\tc).baz(d);")),
        in_method("foo(a)\n\t\t\t\t.bar(b +\n\t\t\t\t\t\tc)\n\t\t\t\t.baz(d);")
    );
}

#[test]
fn outer_wrap_before_an_enum_constant_after_a_wrapped_constant() {
    assert_eq!(
        formatted("enum E {\n\tX(1,\n\t\t\t2), Y(3);\n}\n"),
        "enum E {\n\tX(1,\n\t\t\t2),\n\tY(3);\n}\n"
    );
}

#[test]
fn outer_wrap_keeps_arguments_on_the_line_when_the_first_is_on_the_call_line() {
    let text = in_method("foo(a +\n\t\t\t\tb, c, d);");
    assert_eq!(formatted(&text), text);
}

#[test]
fn outer_wrap_keeps_a_conditional_after_a_wrapped_call_argument() {
    let text = in_method("int x = a + foo(1,\n\t\t\t\t2) + c;");
    assert_eq!(formatted(&text), text);
}

#[test]
fn outer_wrap_keeps_a_later_declarator_after_a_wrapped_initializer() {
    let text = "class A {\n\tint a = foo(1 +\n\t\t\t2), b = 3;\n}\n";
    assert_eq!(formatted(text), text);
}

#[test]
fn outer_wrap_keeps_throws_after_wrapped_parameters() {
    let text = "class A {\n\tvoid m(int a,\n\t\t\tint b) throws E, F {\n\t}\n}\n";
    assert_eq!(formatted(text), text);
}

#[test]
fn outer_wrap_keeps_arguments_after_a_lambda_body() {
    let text = in_method("foo(() -> {\n\t\t\treturn 1;\n\t\t}, b);");
    assert_eq!(formatted(&text), text);
}

#[test]
fn outer_wrap_keeps_arguments_after_an_anonymous_class_body() {
    let text = in_method("foo(new R() {\n\t\t\tint x;\n\t\t}, b);");
    assert_eq!(formatted(&text), text);
}

#[test]
fn outer_wrap_keeps_arguments_after_an_array_initializer() {
    let text = in_method("foo(new int[] {\n\t\t\t\t1, 2\n\t\t}, b);");
    assert_eq!(formatted(&text), text);
}

#[test]
fn outer_wrap_keeps_a_conditional_condition_that_wraps_first() {
    let text = in_method("int x = foo(\n\t\t\t\ta +\n\t\t\t\t\t\tb) > 0 ? c : d;");
    assert_eq!(formatted(&text), text);
}
