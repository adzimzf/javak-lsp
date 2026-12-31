use tower_lsp::lsp_types::Url;

use super::super::completion::member_items;
use crate::indexer::Indexer;
use crate::language::Language;
use crate::parser::Position;

/// The completion items of `b.ke` where `b` is `Box<*>`, as (label, detail, description).
fn items_of_a_star_receiver(class: &str) -> Vec<(String, String, String)> {
    let source = format!(
        "package main\n{class}\nfun <T> Box<T>.keep(): T? = null\n\
         fun use(b: Box<*>) {{\n    b.ke\n}}\n"
    );
    let indexer = Indexer::new();
    let uri = Url::parse("file:///work/Main.kt").unwrap();
    indexer.open(uri.clone(), source.clone(), Language::Kotlin);
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&uri).unwrap();
    let line = source.lines().position(|line| line.contains("b.ke")).unwrap();
    let items = member_items(&snapshot, file, Position { line: line as u32, column: 7 }).unwrap();
    items
        .iter()
        .map(|item| (item.label.clone(), item.detail.clone(), item.description.clone()))
        .collect()
}

#[test]
fn a_star_of_an_out_parameter_is_read_as_its_upper_bound() {
    let items = items_of_a_star_receiver(
        "interface Iterable<out T>\ninterface Box<out T> : Iterable<T> {\n    fun keepValue(): T\n}\n\
         fun <T> Iterable<T>.keepAll(predicate: (T) -> Boolean): Boolean = true",
    );
    let value = items.iter().find(|(label, _, _)| label == "keepValue").map(|(_, _, text)| text);
    assert_eq!(value.map(String::as_str), Some("Any?"), "{items:?}");
    let all: Vec<&String> = items.iter().filter(|(label, _, _)| label == "keepAll").map(|(_, detail, _)| detail).collect();
    assert!(all.iter().any(|detail| detail.contains("(predicate: (Any?) -> Boolean)")), "{items:?}");
}

#[test]
fn a_star_of_an_invariant_parameter_is_still_a_star() {
    let items = items_of_a_star_receiver("interface Box<T> {\n    fun keepValue(): T\n}");
    let value = items.iter().find(|(label, _, _)| label == "keepValue").map(|(_, _, text)| text);
    assert_eq!(value.map(String::as_str), Some("Captured(*)"), "{items:?}");
}

