use super::*;
use crate::feature::semantic::FileView;
use crate::language::Language;
use crate::parser::Position;
use std::sync::Arc;
use tower_lsp::lsp_types::Url;

fn project_file(text: &str) -> FileView {
    FileView {
        uri: Url::parse("file:///demo/Demo.kt").expect("a url"),
        language: Language::Kotlin,
        text: Arc::new(text.to_owned()),
        tree: Arc::new(crate::parser::syntax(Language::Kotlin).tree(text)),
        library: false,
    }
}

/// The declaration named `name` (its first `name(` in the file), as a
/// Kotlin file holds it.
fn with_declaration<T>(source: &str, name: &str, check: impl FnOnce(&Snapshot, &Found<'_>) -> T) -> T {
    let (line, column) = source
        .lines()
        .enumerate()
        .find_map(|(line, text)| text.find(&format!("{name}(")).map(|column| (line, column)))
        .expect("the declaration");
    let snapshot = Snapshot::new(vec![project_file(source)]);
    let uri = Url::parse("file:///demo/Demo.kt").expect("a url");
    let found = snapshot
        .declaration_at(&uri, Position { line: line as u32, column: column as u32 })
        .expect("a declaration at the name");
    check(&snapshot, &found)
}

/// The parameters and the return type of the declaration named `name`.
fn signature_of(source: &str, name: &str) -> (Vec<String>, Option<String>) {
    with_declaration(source, name, |snapshot, found| {
        let signature = signature(snapshot, found, &Bindings::new()).expect("a Kotlin signature");
        (signature.parameters, signature.returns)
    })
}

fn label_name_of(source: &str, name: &str) -> Option<String> {
    with_declaration(source, name, label_name)
}

#[test]
fn a_nullable_parameter_and_return_type_keep_their_question_mark() {
    // Kotlin spec, Type system, Nullable types: `T?` is a type of its own.
    let (parameters, returns) = signature_of(
        "fun f(a: Any?, b: String? = null): Int? {\n    return null\n}\n",
        "f",
    );
    assert_eq!(parameters, vec!["a: Any?", "b: String? = null"]);
    assert_eq!(returns.as_deref(), Some("Int?"));
}

#[test]
fn a_star_projection_keeps_its_star() {
    // Kotlin spec, Type system, Use-site variance: `*` is a type argument.
    let (parameters, _) = signature_of("fun keep(holder: Holder<*>, count: Int) {\n}\n", "keep");
    assert_eq!(parameters, vec!["holder: Holder<*>", "count: Int"]);
}

#[test]
fn a_default_value_is_written_as_in_the_source() {
    // Kotlin spec, Named, positional and default parameters.
    let (parameters, returns) = signature_of("fun h(a: Int = 1, b: String = \"x\") {\n}\n", "h");
    assert_eq!(parameters, vec!["a: Int = 1", "b: String = \"x\""]);
    assert_eq!(returns.as_deref(), Some("Unit"));
}

#[test]
fn a_vararg_is_written_before_its_name() {
    // Kotlin spec, Variable length parameters: `vararg` also on a parameter
    // that is not last.
    let (last, _) = signature_of("fun v(vararg xs: Int): Int {\n    return 0\n}\n", "v");
    assert_eq!(last, vec!["vararg xs: Int"]);
    let (not_last, _) = signature_of("fun w(vararg xs: Int, tail: String) {\n}\n", "w");
    assert_eq!(not_last, vec!["vararg xs: Int", "tail: String"]);
}

#[test]
fn a_function_type_and_a_suspend_function_type_are_written_as_declared() {
    // Kotlin spec, Function types and Suspending function types.
    let (function, _) = signature_of("fun a(cb: (Int, String) -> Unit) {\n}\n", "a");
    assert_eq!(function, vec!["cb: (Int, String) -> Unit"]);
    let (suspend, _) = signature_of("fun d(cb: suspend (Int) -> String) {\n}\n", "d");
    assert_eq!(suspend, vec!["cb: suspend (Int) -> String"]);
}

#[test]
fn a_block_body_without_a_type_returns_unit_and_a_declared_one_is_kept() {
    // Kotlin spec, Function declaration: a block body without a declared
    // type gives Unit.
    let (_, omitted) = signature_of("fun u2() {\n}\n", "u2");
    assert_eq!(omitted.as_deref(), Some("Unit"));
    let (_, declared) = signature_of("fun u(): Unit {\n}\n", "u");
    assert_eq!(declared.as_deref(), Some("Unit"));
}

#[test]
fn an_expression_body_returns_its_inferred_type() {
    // Kotlin spec, Function declaration: an expression body has the type of
    // its expression.
    let (_, returns) = signature_of("fun r() = 1\n", "r");
    assert_eq!(returns.as_deref(), Some("Int"));
}

#[test]
fn a_primary_constructor_has_its_parameters_and_no_return_type() {
    // Kotlin spec, Constructor declaration: a primary constructor takes
    // default parameters; `val` belongs to the property, not the label.
    let (parameters, returns) = signature_of(
        "class Options(val retries: Int = 3, val label: String? = null)\n",
        "Options",
    );
    assert_eq!(parameters, vec!["retries: Int = 3", "label: String? = null"]);
    assert_eq!(returns, None);
}

#[test]
fn an_extension_has_its_receiver_in_front_of_its_name() {
    // Kotlin spec, Extension function declaration: the receiver is written
    // before the name and is not a parameter.
    let source = "fun String.shout(times: Int): String {\n    return this\n}\n";
    assert_eq!(label_name_of(source, "shout").as_deref(), Some("String.shout"));
    let (parameters, _) = signature_of(source, "shout");
    assert_eq!(parameters, vec!["times: Int"]);
}

#[test]
fn a_plain_function_has_no_name_of_its_own() {
    assert_eq!(label_name_of("fun add(a: Int): Int {\n    return a\n}\n", "add"), None);
}

/// The documentation of the declaration named `name`.
fn documentation_of(source: &str, name: &str) -> Option<String> {
    with_declaration(source, name, |snapshot, found| {
        signature(snapshot, found, &Bindings::new()).expect("a Kotlin signature").documentation
    })
}

#[test]
fn a_function_kdoc_is_its_documentation() {
    // Kotlin spec, KDoc: the comment before a declaration documents it.
    let source = "/** Adds two numbers. */\nfun add(a: Int): Int {\n    return a\n}\n";
    assert_eq!(documentation_of(source, "add").as_deref(), Some("Adds two numbers."));
}

#[test]
fn a_class_kdoc_is_the_documentation_of_its_primary_constructor() {
    // Kotlin spec, KDoc: the comment before a class documents the class.
    let source = "/** A box that holds a value. */\nclass Box(val value: Int)\n";
    assert_eq!(
        documentation_of(source, "Box").as_deref(),
        Some("A box that holds a value.")
    );
}

#[test]
fn a_declaration_without_kdoc_has_no_documentation() {
    assert_eq!(documentation_of("fun add(a: Int): Int {\n    return a\n}\n", "add"), None);
}
