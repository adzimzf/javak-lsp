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

/// The signature help of the call at the cursor, which sits right after the
/// last `after` in `source`.
fn help_after(source: &str, after: &str) -> Help {
    let snapshot = Snapshot::new(vec![project_file(source)]);
    let uri = Url::parse("file:///demo/Demo.kt").expect("a url");
    let file = snapshot.file(&uri).expect("the file");
    let offset = source.rfind(after).expect("the text") + after.len();
    let before = &source[..offset];
    let line = before.matches('\n').count() as u32;
    let column = (offset - before.rfind('\n').map_or(0, |at| at + 1)) as u32;
    help_at(&snapshot, file, Position { line, column }).expect("a signature help")
}

#[test]
fn a_call_of_an_outer_class_member_from_an_anonymous_object() {
    // Kotlin spec, Receivers: in an object literal the outer class's `this`
    // is the next implicit receiver after the object's own.
    let help = help_after(
        "open class Base\n\
         class Outer {\n\
         \x20   fun onFail(message: String, count: Int) {}\n\
         \x20   fun run() {\n\
         \x20       val strategy = object : Base() {\n\
         \x20           fun inner() {\n\
         \x20               onFail(\"x\", 1)\n\
         \x20           }\n\
         \x20       }\n\
         \x20   }\n\
         }\n",
        "onFail(",
    );
    assert_eq!(help.name, "onFail");
    assert_eq!(help.active, Some(0));
}

#[test]
fn a_call_of_a_top_level_function() {
    // Kotlin spec, Call without receiver: top-level functions come last.
    let help = help_after(
        "fun helper(first: Int, second: String) {}\n\
         fun top() {\n\
         \x20   helper(1, \"x\")\n\
         }\n",
        "helper(1, ",
    );
    assert_eq!(help.name, "helper");
    assert_eq!(help.active, Some(1));
}

#[test]
fn a_call_of_an_extension_with_an_explicit_receiver() {
    // Kotlin spec, Call with explicit receiver: extensions of the receiver type.
    let help = help_after(
        "fun String.shout(times: Int) {}\n\
         fun f() {\n\
         \x20   \"a\".shout(2)\n\
         }\n",
        "shout(",
    );
    assert_eq!(help.name, "String.shout");
    assert_eq!(help.parameters, vec!["times: Int"]);
    assert_eq!(help.active, Some(0));
}

#[test]
fn a_call_of_a_member_of_an_implicit_receiver() {
    // Kotlin spec, Call without receiver: the extension receiver is an
    // implicit receiver inside the extension.
    let help = help_after(
        "class Box { fun put(item: Int) {} }\n\
         fun Box.fill() {\n\
         \x20   put(1)\n\
         }\n",
        "put(",
    );
    assert_eq!(help.name, "put");
    assert_eq!(help.parameters, vec!["item: Int"]);
    assert_eq!(help.active, Some(0));
}

#[test]
fn a_named_argument_marks_the_parameter_of_its_name() {
    // Kotlin spec, Named, positional and default parameters: a named argument
    // binds to the parameter of that name, whatever its position.
    let before_second = help_after(
        "fun show(text: String, copies: Int) {}\n\
         fun f() {\n\
         \x20   show(copies = 2, text = \"x\")\n\
         }\n",
        "show(copies = ",
    );
    assert_eq!(before_second.name, "show");
    assert_eq!(before_second.active, Some(1));
    let in_second_written = help_after(
        "fun show(text: String, copies: Int) {}\n\
         fun f() {\n\
         \x20   show(copies = 2, text = \"x\")\n\
         }\n",
        "text = ",
    );
    assert_eq!(in_second_written.active, Some(0));
}

/// The parameters of the signature help at the call, as the label shows them.
fn labelled_parameters(source: &str, after: &str) -> Vec<String> {
    help_after(&close(source), after).parameters
}

/// The source with the call and the function left open at its end closed.
fn close(source: &str) -> String {
    format!("{source})\n}}\n")
}

#[test]
fn a_constructor_label_shows_the_type_its_argument_binds() {
    // Kotlin spec, Type inference: `Box(tag, text)` binds `V` to `String`.
    let source = "class Tag\nclass Box<V>(val tag: Tag, val content: V)\n\
                  fun wrap(tag: Tag, text: String) {\n    Box(tag, text";
    assert_eq!(
        labelled_parameters(source, "Box(tag, text"),
        vec!["tag: Tag", "content: String"]
    );
}

#[test]
fn a_constructor_label_shows_a_caller_type_parameter_and_a_nullable_type() {
    // Kotlin spec, Type inference: the bound type is the argument's type,
    // `?` included.
    let caller = "class Tag\nclass Box<V>(val tag: Tag, val content: V)\n\
                  fun <Item> wrap(tag: Tag, item: Item) {\n    Box(tag, item";
    assert_eq!(
        labelled_parameters(caller, "Box(tag, item"),
        vec!["tag: Tag", "content: Item"]
    );
    let nullable = "class Tag\nclass Box<V>(val tag: Tag, val content: V)\n\
                    fun wrap(tag: Tag, text: String?) {\n    Box(tag, text";
    assert_eq!(
        labelled_parameters(nullable, "Box(tag, text"),
        vec!["tag: Tag", "content: String?"]
    );
}

#[test]
fn a_constructor_label_keeps_a_type_parameter_no_argument_binds() {
    // Kotlin spec, Type inference: an unsolved type variable keeps its name.
    let source = "class Tag\nclass Box<V>(val tag: Tag, val content: V)\n\
                  fun wrap(tag: Tag) {\n    Box(tag, ";
    assert_eq!(
        labelled_parameters(source, "Box(tag, "),
        vec!["tag: Tag", "content: V"]
    );
}

#[test]
fn a_function_label_shows_the_type_its_argument_binds() {
    // Kotlin spec, Type inference: `pick(text)` binds `T` to `String`.
    let source = "fun <T> pick(item: T): T = item\n\
                  fun use(text: String) {\n    pick(text";
    assert_eq!(labelled_parameters(source, "pick(text"), vec!["item: String"]);
}

#[test]
fn a_function_label_binds_a_caller_type_parameter_in_a_function_type() {
    // Kotlin spec, Type inference: the bound type may be the caller's own `T`.
    let source = "fun <R> attempt(step: () -> R): R = TODO()\n\
                  fun <T> run(step: () -> T) {\n    attempt(step";
    assert_eq!(labelled_parameters(source, "attempt(step"), vec!["step: () -> T"]);
}

#[test]
fn a_function_label_binds_a_parameter_of_a_function_type() {
    // Kotlin spec, Type inference: `(T) -> R` given `(String) -> Int` binds
    // `T` to `String`.
    let source = "fun <T, R> apply(step: (T) -> R): R = TODO()\n\
                  fun run(step: (String) -> Int) {\n    apply(step";
    assert_eq!(
        labelled_parameters(source, "apply(step"),
        vec!["step: (String) -> Int"]
    );
}

#[test]
fn a_nullable_result_loses_one_question_mark_in_the_binding() {
    // Kotlin spec, Type inference: `R?` given `Any?` binds `R` to `Any`.
    let source = "fun <R> attempt(step: () -> R?): R? = TODO()\n\
                  fun run(step: () -> Any?) {\n    attempt(step";
    assert_eq!(labelled_parameters(source, "attempt(step"), vec!["step: () -> Any?"]);
}

#[test]
fn a_plain_function_may_stand_for_a_suspend_parameter() {
    // Kotlin spec, Subtyping: a suspending function type is not a supertype
    // of a plain one, but a plain function type is accepted for a suspend
    // parameter (the label binds `R` to `Int`).
    let source = "fun <R> attempt(step: suspend () -> R): R = TODO()\n\
                  fun run(step: () -> Int) {\n    attempt(step";
    assert_eq!(
        labelled_parameters(source, "attempt(step"),
        vec!["step: suspend () -> Int"]
    );
}

#[test]
fn a_function_type_with_another_parameter_count_binds_nothing() {
    // Kotlin spec, Subtyping: a function type with another number of
    // parameters is not a subtype, so nothing is bound.
    let source = "fun <R> attempt(step: (Int) -> R): R = TODO()\n\
                  fun run(step: () -> Any?) {\n    attempt(step";
    assert_eq!(labelled_parameters(source, "attempt(step"), vec!["step: (Int) -> R"]);
}

#[test]
fn a_lambda_argument_leaves_the_label_as_declared() {
    // Kotlin spec, Type inference: a lambda is inferred from its parameter,
    // the label keeps `R` as declared here (no recursion into the lambda).
    let source = "fun <R> attempt(step: suspend () -> R): R = TODO()\n\
                  fun run() {\n    attempt({ 1 }";
    assert_eq!(
        labelled_parameters(source, "attempt({ 1 }"),
        vec!["step: suspend () -> R"]
    );
}

#[test]
fn a_suspend_parameter_binds_a_nullable_result() {
    // Kotlin spec, Type inference: `R` of `suspend () -> R` given
    // `suspend () -> Any?` is `Any?`.
    let source = "fun <R> attempt(step: suspend () -> R): R = TODO()\n\
                  fun run(step: suspend () -> Any?) {\n    attempt(step";
    assert_eq!(
        labelled_parameters(source, "attempt(step"),
        vec!["step: suspend () -> Any?"]
    );
}

#[test]
fn a_nullable_function_type_keeps_its_parentheses_in_the_label() {
    let source = "fun <R> attempt(step: (() -> R)?): R = TODO()\n\
                  fun run(step: (() -> Int)?) {\n    attempt(step";
    assert_eq!(
        labelled_parameters(source, "attempt(step"),
        vec!["step: (() -> Int)?"]
    );
}

#[test]
fn a_nullable_function_type_keeps_the_question_mark_of_its_result() {
    let source = "fun <R> attempt(step: (() -> R)?): R = TODO()\n\
                  fun run(step: (() -> Int?)?) {\n    attempt(step";
    assert_eq!(
        labelled_parameters(source, "attempt(step"),
        vec!["step: (() -> Int?)?"]
    );
}

#[test]
fn a_declared_nullable_result_takes_one_question_mark_off() {
    let source = "fun <R> attempt(step: () -> R?): R? = TODO()\n\
                  fun run(step: () -> Any) {\n    attempt(step";
    assert_eq!(labelled_parameters(source, "attempt(step"), vec!["step: () -> Any?"]);
}

#[test]
fn a_suspend_function_binds_nothing_for_a_plain_parameter() {
    let source = "fun <R> attempt(step: () -> R): R = TODO()\n\
                  fun run(step: suspend () -> Any?) {\n    attempt(step";
    assert_eq!(labelled_parameters(source, "attempt(step"), vec!["step: () -> R"]);
}
