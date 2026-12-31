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
