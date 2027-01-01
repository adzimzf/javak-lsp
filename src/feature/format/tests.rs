use super::*;

fn formatted(text: &str) -> String {
    let options = Options {
        tab_size: 4,
        insert_spaces: false,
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
