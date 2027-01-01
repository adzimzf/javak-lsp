use crate::indexer::Indexer;
use crate::language::Language;
use crate::parser::Position;
use tower_lsp::lsp_types::Url;

#[test]
fn an_extension_of_another_package_is_not_hidden_by_a_nearer_receiver() {
    let std = "package kotlin.collections\ninterface Iterable<out T>\ninterface Collection<out E> : Iterable<E>\ninterface List<out E> : Collection<E>\n";
    let near = "package one\nfun <T> Collection<T>?.isEmpty2(): Boolean = true\n";
    let far = "package two\nfun Collection<*>?.isEmpty2(): Boolean = true\n";
    let main = "package main\nfun use(items: List<String>) {\n    items.isEm\n}\n";
    let indexer = Indexer::new();
    for (name, text) in [("Std", std), ("One", near), ("Two", far), ("Main", main)] {
        indexer.open(Url::parse(&format!("file:///work/{name}.kt")).unwrap(), text.to_owned(), Language::Kotlin);
    }
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&Url::parse("file:///work/Main.kt").unwrap()).unwrap();
    let items = super::member_items(&snapshot, file, Position { line: 2, column: 14 }).unwrap();
    let details: Vec<&str> = items.iter().filter(|item| item.label == "isEmpty2").map(|item| item.detail.as_str()).collect();
    assert_eq!(details.len(), 2, "{details:?}");
}

fn labels_of(std: &str, extensions: &str) -> Vec<String> {
    let main = "package main\nfun use(text: Text) {\n    text.sub\n}\n";
    let indexer = Indexer::new();
    for (name, text) in [("Std", std), ("Ext", extensions), ("Main", main)] {
        indexer.open(Url::parse(&format!("file:///work/{name}.kt")).unwrap(), text.to_owned(), Language::Kotlin);
    }
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&Url::parse("file:///work/Main.kt").unwrap()).unwrap();
    let items = super::member_items(&snapshot, file, Position { line: 2, column: 12 }).unwrap();
    items.iter().filter(|item| item.label == "sub").map(|item| item.detail.clone()).collect()
}

#[test]
fn an_extension_with_other_parameter_names_than_the_member_is_listed() {
    let std = "package main\nclass Text {\n    fun sub(startIndex: Int, endIndex: Int): String = \"\"\n}\n";
    let other = labels_of(std, "package main\nfun Text.sub(start: Int, end: Int): String = \"\"\n");
    assert_eq!(other.len(), 2, "{other:?}");
    let same = labels_of(std, "package main\nfun Text.sub(startIndex: Int, endIndex: Int): String = \"\"\n");
    assert_eq!(same.len(), 1, "{same:?}");
}

fn star_labels(member: &str) -> Vec<String> {
    let source = format!(
        "package main\nclass Either<out A, out B> {{\n{member}}}\nfun <B> Either<*, B>.orNull(): B? = null\n\
         fun use(value: Either<String, Int>) {{\n    value.orNu\n}}\n"
    );
    let indexer = Indexer::new();
    let uri = Url::parse("file:///work/Main.kt").unwrap();
    indexer.open(uri.clone(), source.clone(), Language::Kotlin);
    let snapshot = indexer.snapshot();
    let file = snapshot.file(&uri).unwrap();
    let line = source.lines().position(|line| line.contains("value.orNu")).unwrap();
    let items = super::member_items(&snapshot, file, Position { line: line as u32, column: 13 }).unwrap();
    items.iter().map(|item| format!("{}{}", item.label, item.detail)).collect()
}

#[test]
fn an_extension_of_a_star_receiver_is_not_hidden_by_a_member_of_its_name() {
    assert_eq!(star_labels(""), ["orNull() for Either<*, B> in main"]);
    assert_eq!(
        star_labels("fun orNull(): B? = null\n"),
        ["orNull()", "orNull() for Either<*, B> in main"]
    );
}
