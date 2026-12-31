use super::*;
use crate::language::Language;
use crate::parser::syntax;
use std::sync::Arc;
use tower_lsp::lsp_types::Url;

fn found(text: &str) -> Vec<Problem> {
    let tree = syntax(Language::Kotlin).tree(text);
    let file = FileView {
        uri: Url::parse("file:///demo/Main.kt").expect("a url"),
        language: Language::Kotlin,
        text: Arc::new(text.to_owned()),
        tree: Arc::new(tree),
        library: false,
    };
    problems(&file)
}

fn fix_edit(problem: &Problem) -> (usize, usize, String) {
    let edit = &problem.data.as_ref().expect("data")["fixes"][0]["modCommandData"]["edits"][0];
    (
        edit["from"].as_u64().expect("from") as usize,
        edit["to"].as_u64().expect("to") as usize,
        edit["text"].as_str().expect("text").to_owned(),
    )
}

#[test]
fn a_class_type_parameter_with_a_nullable_any_bound_is_redundant() {
    let found = found("package com.demo\n\nclass Box<T : Any?>(val value: T)\n");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].code, "RedundantUpperBound");
    assert_eq!(found[0].message, "Redundant upper bound 'Any?'");
    assert!(found[0].warning);
    assert!(found[0].unnecessary);
    assert_eq!(found[0].at.line, 2);
    assert_eq!(found[0].at.column, 14);
    assert_eq!(found[0].end.column, 18);
    // The fix removes " : Any?", from the end of the name to the end of the bound.
    assert_eq!(fix_edit(&found[0]), (29, 36, String::new()));
}

#[test]
fn a_function_type_parameter_with_a_nullable_any_bound_is_redundant() {
    let found = found("package com.demo\n\nfun <T : Any?> show(value: T): T = value\n");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].at.column, 9);
    assert_eq!(found[0].end.column, 13);
    assert_eq!(fix_edit(&found[0]), (24, 31, String::new()));
}

#[test]
fn an_extension_property_type_parameter_with_a_nullable_any_bound_is_redundant() {
    let found = found("package com.demo\n\nval <T : Any?> T.show: T get() = this\n");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].at.column, 9);
    assert_eq!(fix_edit(&found[0]), (24, 31, String::new()));
}

#[test]
fn a_qualified_nullable_any_bound_is_redundant() {
    let found = found("package com.demo\n\nfun <T : kotlin.Any?> show(value: T): T = value\n");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].at.column, 9);
    assert_eq!(found[0].end.column, 20);
}

#[test]
fn a_non_null_any_bound_is_not_redundant() {
    let found = found("package com.demo\n\nfun <T : Any> show(value: T): T = value\n");
    assert!(found.is_empty());
}

#[test]
fn a_nullable_any_bound_in_a_where_clause_is_not_judged() {
    let found = found(
        "package com.demo\n\nfun <T> show(value: T): T where T : Any? = value\n",
    );
    assert!(found.is_empty());
}

#[test]
fn a_type_parameter_without_a_bound_is_not_judged() {
    let found = found("package com.demo\n\nfun <T> show(value: T): T = value\n");
    assert!(found.is_empty());
}
