use super::*;
use crate::language::Language;
use crate::parser::syntax;
use std::sync::Arc;
use tower_lsp::lsp_types::Url;

const REPOSITORY: &str = "package demo\n\ninterface Repository<K, V> {\n    fun find(key: K): V?\n    fun all(): List<V>\n}\n\nclass Isbn\n\nclass Book\n\n";

fn view(path: &str, language: Language, text: &str) -> FileView {
    FileView {
        uri: Url::parse(&format!("file:///demo/{path}")).expect("a url"),
        language,
        text: Arc::new(text.to_owned()),
        tree: Arc::new(syntax(language).tree(text)),
        library: false,
    }
}

fn messages(code: &str) -> Vec<String> {
    let file = view("Main.kt", Language::Kotlin, &format!("{REPOSITORY}{code}\n"));
    let snapshot = Snapshot::new(vec![file.clone()]);
    problems(&snapshot, &file)
        .into_iter()
        .map(|problem| problem.message)
        .collect()
}

fn missing(class: &str, member: &str) -> Vec<String> {
    vec![format!(
        "Class '{class}' is not abstract and does not implement abstract member:\n{member}"
    )]
}

#[test]
fn a_missing_function_is_reported_from_the_keyword_to_the_name() {
    let code = "class Memory<K, V> : Repository<K, V> {\n    override fun find(key: K): V? = null\n}";
    assert_eq!(messages(code), missing("Memory", "fun all(): List<V>"));
    let file = view("Main.kt", Language::Kotlin, &format!("{REPOSITORY}{code}\n"));
    let snapshot = Snapshot::new(vec![file.clone()]);
    let found = problems(&snapshot, &file);
    let line = REPOSITORY.lines().count() as u32;
    assert_eq!((found[0].at.line, found[0].at.column), (line, 0));
    assert_eq!((found[0].end.line, found[0].end.column), (line, 12));
}

#[test]
fn the_message_has_the_type_arguments_of_the_class() {
    assert_eq!(
        messages("class Books : Repository<Isbn, Book> {\n    override fun find(key: Isbn): Book? = null\n}"),
        missing("Books", "fun all(): List<Book>")
    );
    assert_eq!(
        messages("class Books : Repository<Isbn, Book> {\n    override fun all(): List<Book> = TODO()\n}"),
        missing("Books", "fun find(key: Isbn): Book?")
    );
}

#[test]
fn a_constructor_parameter_without_val_implements_nothing() {
    assert_eq!(
        messages("class Books(all: Int) : Repository<Isbn, Book> {\n    override fun find(key: Isbn): Book? = null\n}"),
        missing("Books", "fun all(): List<Book>")
    );
    let code = "interface Named {\n    val name: String\n    fun greet(): String\n}\nclass Person(name: String) : Named {\n    override fun greet(): String = \"x\"\n}";
    // A missing property: its wording is not known.
    assert!(messages(code).is_empty(), "{:?}", messages(code));
}

#[test]
fn a_class_that_implements_all_members_is_not_reported() {
    for code in [
        "class Books<K, V> : Repository<K, V> {\n    override fun find(key: K): V? = null\n    override fun all(): List<V> = listOf()\n}",
        "sealed interface Member {\n    val id: Int\n    val name: String\n    class Student(override val id: Int, override val name: String, val school: String) : Member\n}",
        "interface Named {\n    val name: String\n}\nclass Person(override val name: String) : Named",
        "interface Named {\n    val name: String\n}\nclass Person(override val name: String) : Named {\n    fun greet() {}\n}",
        "interface Named {\n    val name: String\n        get() = \"x\"\n    fun greet() {}\n    fun shout() = name\n}\nclass Person : Named",
        "open class Base {\n    fun find(key: Isbn): Book? = null\n    fun all(): List<Book> = TODO()\n}\nclass Books : Base(), Repository<Isbn, Book>",
    ] {
        assert!(messages(code).is_empty(), "{code}: {:?}", messages(code));
    }
}

#[test]
fn a_class_that_cannot_be_judged_is_not_reported() {
    for code in [
        "abstract class Books : Repository<Isbn, Book>",
        "data class Books(val id: Int) : Repository<Isbn, Book>",
        "object Books : Repository<Isbn, Book>",
        "val books = object : Repository<Isbn, Book> {}",
        "interface Books : Repository<Isbn, Book>",
        "class Books(items: Repository<Isbn, Book>) : Repository<Isbn, Book> by items",
        "class Books : Repository<Isbn, Book>, Runnable {\n    override fun find(key: Isbn): Book? = null\n}",
        "class Books : Unknown()",
        // Two members are missing.
        "class Books : Repository<Isbn, Book>",
        // The `?` of the argument is lost.
        "class Books : Repository<Isbn, Book?> {\n    override fun find(key: Isbn): Book? = null\n}",
    ] {
        assert!(messages(code).is_empty(), "{code}: {:?}", messages(code));
    }
}

#[test]
fn a_nested_class_is_judged_against_the_interface_around_it() {
    assert_eq!(
        messages("sealed interface Member {\n    fun id(): Int\n    class Student : Member\n}"),
        missing("Student", "fun id(): Int")
    );
}

#[test]
fn a_java_supertype_is_not_judged() {
    let java = view(
        "Shape.java",
        Language::Java,
        "package demo;\n\npublic interface Shape {\n    int area();\n}\n",
    );
    let kotlin = view(
        "Main.kt",
        Language::Kotlin,
        "package demo\n\nclass Square : Shape\n",
    );
    let snapshot = Snapshot::new(vec![java, kotlin.clone()]);
    assert!(problems(&snapshot, &kotlin).is_empty());
}
