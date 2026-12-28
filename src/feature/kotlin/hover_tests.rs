use super::*;

fn parameters(library: bool) -> Vec<String> {
    let tree = raw_tree("data class Left<out A>(val value: A, private var n: Int = 1)\n").unwrap();
    tree.walk()
        .into_iter()
        .filter(|node| node.kind == "class_parameter")
        .map(|node| class_parameter(node, library))
        .collect()
}

fn cast_of(source: &str) -> Option<String> {
    let tree = raw_tree(source).unwrap();
    let function = tree.walk().into_iter().find(|node| node.kind == "function_declaration")?;
    body_cast_type(function).map(type_text)
}

#[test]
fn a_function_written_as_a_cast_returns_the_type_written_after_the_as() {
    let source = "fun <L, R> B<E<L, R>>.isRight() =\n  assert { } as A.B<E.Right<R>>\n";
    assert_eq!(cast_of(source).as_deref(), Some("A.B<E.Right<R>>"));
    assert_eq!(cast_of("fun f() = g() as? Int\n"), None);
    assert_eq!(cast_of("fun f() = g()\n"), None);
}

#[test]
fn a_constructor_property_of_a_library_is_written_as_a_parameter() {
    assert_eq!(parameters(true), vec!["value: A", "n: Int = ..."]);
}

#[test]
fn a_constructor_property_of_a_project_keeps_its_binding() {
    assert_eq!(
        parameters(false),
        vec!["val value: A", "private var n: Int = ..."]
    );
}

fn type_parameters_of(source: &str) -> String {
    let tree = raw_tree(source).unwrap();
    let function = tree
        .walk()
        .into_iter()
        .find(|node| node.kind == "function_declaration")
        .unwrap();
    type_parameters(function, true)
}

#[test]
fn a_type_parameter_with_the_default_bound_is_written_without_it() {
    // Kotlin spec, Type system, Type parameters: `F` is `F <: kotlin.Any?`.
    assert_eq!(type_parameters_of("fun <T : Any?> expectCatching() {}\n"), "<T>");
    assert_eq!(type_parameters_of("fun <T> expectCatching() {}\n"), "<T>");
}

#[test]
fn a_project_class_named_any_keeps_the_written_bound() {
    // A project `Any` is not kotlin.Any, so `Any?` is not the default there.
    let tree = raw_tree("fun <T : Any?> f() {}\n").unwrap();
    let function = tree
        .walk()
        .into_iter()
        .find(|node| node.kind == "function_declaration")
        .unwrap();
    assert_eq!(type_parameters(function, false), "<T : Any?>");
}

#[test]
fn a_where_clause_with_the_default_bound_is_left_out() {
    let where_of = |source: &str| {
        let tree = raw_tree(source).unwrap();
        let function = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "function_declaration")
            .unwrap();
        where_clause(function, true)
    };
    assert_eq!(where_of("fun <T> f() where T : Any?\n"), "");
    assert_eq!(where_of("fun <T> f() where T : Any?, T : Foo\n"), " where T : Foo");
    assert_eq!(where_of("fun <T> f() where T : Foo\n"), " where T : Foo");
}

#[test]
fn a_type_parameter_with_another_bound_keeps_it() {
    // Kotlin spec, Declarations: `T : U` is a restriction. Only `Any?` is the default.
    assert_eq!(type_parameters_of("fun <T : Any> f() {}\n"), "<T : Any>");
    assert_eq!(
        type_parameters_of("fun <T : Comparable<T>> f() {}\n"),
        "<T : Comparable<T>>"
    );
    assert_eq!(type_parameters_of("fun <T : Foo?> f() {}\n"), "<T : Foo?>");
}

#[test]
fn a_library_member_is_written_without_override() {
    let mut modifiers = Modifiers {
        annotations: Vec::new(),
        words: vec!["override".to_owned(), "inline".to_owned()],
    };
    forget_override_of_library(&mut modifiers, false);
    assert_eq!(modifiers.words.len(), 2);
    forget_override_of_library(&mut modifiers, true);
    assert_eq!(modifiers.words, vec!["inline"]);
}
#[test]
fn a_fully_qualified_type_loses_every_package_word() {
    assert_eq!(
        without_packages("(T) -> java.math.BigDecimal"),
        "(T) -> BigDecimal"
    );
    assert_eq!(without_packages("Map<java.util.regex.Pattern, kotlin.Int>"), "Map<Pattern, Int>");
}

#[test]
fn a_comment_with_a_blank_line_inside_belongs_to_its_declaration() {
    let text = "/**\n * Returns it.\n\n * @param other the other.\n */\npublic fun CharSequence.common(other: CharSequence): String {\n    return \"\"\n}";
    let lines: Vec<&str> = text.lines().collect();
    let tree = raw_tree(text).unwrap();
    let function = tree
        .walk()
        .into_iter()
        .find(|node| node.kind == "function_declaration")
        .unwrap();
    let snippet = Snippet::of(&lines, function).unwrap();
    assert_eq!(snippet.first_line, 0);
    assert!(snippet.declaration(function.child("name").unwrap().start).is_some());
}
