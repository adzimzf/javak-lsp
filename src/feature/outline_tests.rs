use super::*;
use crate::language::Language;

fn outline(text: &str) -> Vec<Symbol> {
    java(&crate::parser::syntax(Language::Java).tree(text))
}

/// The first symbol named `name`, searching the children of each symbol too.
fn find<'a>(symbols: &'a [Symbol], name: &str) -> &'a Symbol {
    fn search<'a>(symbols: &'a [Symbol], name: &str) -> Option<&'a Symbol> {
        symbols.iter().find_map(|symbol| {
            if symbol.name == name {
                Some(symbol)
            } else {
                search(&symbol.children, name)
            }
        })
    }
    search(symbols, name).unwrap_or_else(|| panic!("no symbol named {name}"))
}

/// Start and end of a symbol as (line, column) pairs.
fn span(symbol: &Symbol) -> ((u32, u32), (u32, u32)) {
    (
        (symbol.start.line, symbol.start.column),
        (symbol.end.line, symbol.end.column),
    )
}

#[test]
fn a_field_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("class A {\n    int x; // c\n}\n");
    assert_eq!(span(find(&symbols, "x")), ((1, 4), (1, 15)));
}

#[test]
fn both_fields_of_one_declaration_end_at_the_trailing_comment() {
    let symbols = outline("class A {\n    int a, b; // two\n}\n");
    assert_eq!(span(find(&symbols, "a")), ((1, 4), (1, 20)));
    assert_eq!(span(find(&symbols, "b")), ((1, 4), (1, 20)));
}

#[test]
fn a_field_ends_at_the_end_of_a_block_comment_on_its_line() {
    let symbols = outline("class A {\n    int x = 1; /* c */\n    int y;\n}\n");
    assert_eq!(span(find(&symbols, "x")), ((1, 4), (1, 22)));
}

#[test]
fn a_field_ends_at_the_last_of_its_trailing_comments_on_its_line() {
    let symbols = outline("class A {\n    int count = 1; /* a */ // b\n    int delay;\n}\n");
    assert_eq!(span(find(&symbols, "count")), ((1, 4), (1, 31)));
    assert_eq!(span(find(&symbols, "delay")), ((2, 4), (2, 14)));
}

#[test]
fn a_javadoc_after_a_field_does_not_end_it_and_leads_the_next() {
    let symbols = outline("class A {\n    int p = 5; /** x */\n    int b;\n}\n");
    assert_eq!(span(find(&symbols, "p")), ((1, 4), (1, 14)));
    assert_eq!(span(find(&symbols, "b")), ((1, 15), (2, 10)));
}

#[test]
fn a_block_comment_that_ends_on_a_later_line_does_not_end_the_field() {
    let symbols = outline("class A {\n    int l = 2; /* a\n b */\n    int t;\n}\n");
    assert_eq!(span(find(&symbols, "l")), ((1, 4), (1, 14)));
    assert_eq!(span(find(&symbols, "t")), ((1, 15), (3, 10)));
}

#[test]
fn a_comment_on_the_next_line_does_not_end_the_field_and_leads_the_next() {
    let symbols = outline("class A {\n    int w = 4;\n    // next\n    int h;\n}\n");
    assert_eq!(span(find(&symbols, "w")), ((1, 4), (1, 14)));
    assert_eq!(span(find(&symbols, "h")), ((2, 4), (3, 10)));
}

#[test]
fn a_method_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("class A {\n    int next() { return 1; } // advance\n}\n");
    assert_eq!(span(find(&symbols, "next()")), ((1, 4), (1, 39)));
}

#[test]
fn a_constructor_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("class A {\n    A() { } // empty\n}\n");
    assert_eq!(span(find(&symbols, "A()")), ((1, 4), (1, 20)));
}

#[test]
fn an_abstract_method_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("abstract class A {\n    abstract int area(); // units\n}\n");
    assert_eq!(span(find(&symbols, "area()")), ((1, 4), (1, 33)));
}

#[test]
fn an_annotation_element_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("@interface Tag {\n    String value(); // text\n}\n");
    assert_eq!(span(find(&symbols, "value()")), ((1, 4), (1, 27)));
}

#[test]
fn a_nested_class_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("class Outer {\n    static class Inner { } // nested\n\n    int after;\n}\n");
    assert_eq!(span(find(&symbols, "Inner")), ((1, 4), (1, 36)));
    assert_eq!(span(find(&symbols, "after")), ((3, 4), (3, 14)));
}

#[test]
fn a_top_level_class_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("class Empty { } // nothing inside\n");
    assert_eq!(span(find(&symbols, "Empty")), ((0, 0), (0, 33)));
}

#[test]
fn an_interface_and_an_enum_end_at_their_trailing_line_comment() {
    let symbols = outline("interface I { } // i\nenum E { } // e\n");
    assert_eq!(span(find(&symbols, "I")), ((0, 0), (0, 20)));
    assert_eq!(span(find(&symbols, "E")), ((1, 0), (1, 15)));
}

#[test]
fn a_record_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("record Range(int low, int high) {\n} // bounds\n");
    assert_eq!(span(find(&symbols, "Range")), ((0, 0), (1, 11)));
}

#[test]
fn a_record_component_ends_at_its_own_end_and_the_next_one_leads_with_the_comment() {
    let symbols = outline("record Pt(int x, // horizontal\n    int y) {\n}\n");
    assert_eq!(span(find(&symbols, "x")), ((0, 10), (0, 15)));
    assert_eq!(span(find(&symbols, "y")), ((0, 17), (1, 9)));
}

#[test]
fn an_enum_constant_without_a_body_takes_no_comment_and_the_next_one_leads_with_it() {
    let symbols = outline("enum Level {\n    LOW, // low\n    MID;\n}\n");
    assert_eq!(span(find(&symbols, "LOW")), ((1, 4), (1, 7)));
    assert_eq!(span(find(&symbols, "MID")), ((1, 9), (2, 7)));
}

#[test]
fn an_enum_constant_with_a_body_takes_no_comment_and_the_next_one_leads_with_it() {
    let source = "enum Op {\n    P { int go() { return 1; } }, // add\n    M { int go() { return 2; } }; // sub\n    abstract int a();\n}\n";
    let symbols = outline(source);
    assert_eq!(span(find(&symbols, "P")), ((1, 4), (1, 32)));
    assert_eq!(span(find(&symbols, "M")), ((1, 34), (2, 32)));
    assert_eq!(span(find(&symbols, "a()")), ((2, 34), (3, 21)));
    // The body keeps the constant's own start, not the comment before it.
    let body = &find(&symbols, "M").children[0];
    assert_eq!(span(body), ((2, 4), (2, 32)));
}

#[test]
fn an_enum_field_after_the_constants_ends_at_its_trailing_comment() {
    let symbols = outline("enum Mode {\n    ON, OFF;\n    int code; // numeric\n}\n");
    assert_eq!(span(find(&symbols, "code")), ((2, 4), (2, 24)));
}

#[test]
fn a_package_ends_at_the_end_of_its_trailing_line_comment() {
    let symbols = outline("package com.demo; // the package\n\nclass Main {\n}\n");
    assert_eq!(span(&symbols[0]), ((0, 0), (0, 32)));
    let selection = symbols[0].selection.1;
    assert_eq!((selection.line, selection.column), (0, 32));
}

#[test]
fn a_field_with_an_anonymous_class_ends_at_its_semicolon() {
    let source = "class Holder {\n    Runnable task;\n    {\n        task = new Runnable() { public void run() { } }; // anon\n    }\n}\n";
    let symbols = outline(source);
    assert_eq!(span(find(&symbols, "task")), ((1, 4), (1, 18)));
}

#[test]
fn a_field_before_a_line_comment_and_crlf_ends_before_the_carriage_return() {
    let symbols = outline("class A {\r\n    int x; // c\r\n    int y;\r\n}\r\n");
    assert_eq!(span(find(&symbols, "x")), ((1, 4), (1, 15)));
}

#[test]
fn a_field_before_a_block_comment_and_crlf_ends_at_the_comment() {
    let symbols = outline("class A {\r\n    int x; /* c */\r\n    int y;\r\n}\r\n");
    assert_eq!(span(find(&symbols, "x")), ((1, 4), (1, 18)));
}
