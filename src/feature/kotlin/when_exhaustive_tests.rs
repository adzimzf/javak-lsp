use super::*;
use crate::language::Language;
use crate::parser::syntax;
use std::sync::Arc;
use tower_lsp::lsp_types::Url;

const MEMBER: &str = "package demo\n\nsealed interface Member {\n    val name: String\n\n    data class Student(override val name: String) : Member\n    data class Staff(override val name: String) : Member\n}\n";

fn view(path: &str, text: &str) -> FileView {
    FileView {
        uri: Url::parse(&format!("file:///demo/{path}")).expect("a url"),
        language: Language::Kotlin,
        text: Arc::new(text.to_owned()),
        tree: Arc::new(syntax(Language::Kotlin).tree(text)),
        library: false,
    }
}

fn found(types: &str, code: &str) -> Vec<Problem> {
    let file = view("Main.kt", &format!("package demo\n\n{code}\n"));
    let snapshot = Snapshot::new(vec![view("Member.kt", types), file.clone()]);
    problems(&snapshot, &file)
}

fn messages(code: &str) -> Vec<String> {
    found(MEMBER, code).into_iter().map(|one| one.message).collect()
}

const STAFF: &str =
    "'when' expression must be exhaustive. Add the 'is Staff' branch or an 'else' branch.";

#[test]
fn a_missing_class_is_reported_on_the_keyword() {
    let code = "fun Member.describe(): String = when (this) {\n    is Member.Student -> name\n}";
    let reported = found(MEMBER, code);
    assert_eq!(reported.len(), 1);
    assert_eq!(reported[0].message, STAFF);
    assert_eq!((reported[0].at.line, reported[0].at.column), (2, 32));
    assert_eq!((reported[0].end.line, reported[0].end.column), (2, 36));
}

#[test]
fn a_parameter_a_return_and_an_argument_are_judged() {
    for code in [
        "fun f(m: Member): Int {\n    return when (m) { is Member.Student -> 1 }\n}",
        "fun f(m: Member) {\n    val x = when (m) { is Member.Student -> 1 }\n}",
        "fun f(m: Member) {\n    println(when (m) { is Member.Student -> 1 })\n}",
    ] {
        assert_eq!(messages(code), vec![STAFF], "{code}");
    }
}

#[test]
fn a_when_that_cannot_be_judged_is_not_reported() {
    for code in [
        "fun f(m: Member) = when (m) {\n    is Member.Student -> 1\n    is Member.Staff -> 2\n}",
        "fun f(m: Member) = when (m) { is Member.Student, is Member.Staff -> 1 }",
        "fun f(m: Member) = when (m) {\n    is Member.Student -> 1\n    else -> 2\n}",
        "fun f(m: Member) = when (m) { is Member -> 1 }",
        "fun f(m: Member) = when (m) { !is Member.Student -> 1 }",
        "fun f(m: Member) = when (m) { is Unknown -> 1 }",
        "fun f(m: Member?) = when (m) { is Member.Student -> 1 }",
        "fun Member?.f() = when (this) { is Member.Student -> 1 }",
        "fun f(m: Member) {\n    when (m) { is Member.Student -> println() }\n}",
        "fun f(m: Member): Int {\n    if (m is Member.Staff) return 0\n    return when (m) { is Member.Student -> 1 }\n}",
        "fun f(m: Member) = when {\n    m is Member.Student -> 1\n    else -> 2\n}",
        "fun f(m: Any) = when (m) { is Member.Student -> 1 }",
        "fun f(all: List<Any>) = all.map { m: Any -> when (m) { is Member.Student -> 1 } }",
        "fun Member.f() = run { with(1) { when (this) { is Member.Student -> 1 } } }",
        "fun <Member> f(m: Member) = when (m) { is String -> 1 }",
        "fun f(m: Member) = when (val x = m) { is Member.Student -> 1 }",
        "fun f() {\n    val m: Member = Member.Student(\"a\")\n    val x = when (m) { is Member.Student -> 1 }\n}",
    ] {
        assert!(messages(code).is_empty(), "{code}: {:?}", messages(code));
    }
}

#[test]
fn a_missing_subtype_of_unknown_wording_is_not_reported() {
    let code = "fun f(s: S) = when (s) { is A -> 1 }";
    for types in [
        "package demo\nsealed class S\nclass A : S()\nobject B : S()\n",
        "package demo\nsealed class S\nclass A : S()\nsealed class B : S()\n",
        "package demo\nsealed class S\nclass A : S()\nclass B<T> : S()\n",
        "package demo\nsealed class S\nclass A : S()\nclass B : S()\nclass C : S()\n",
        "package demo\nsealed interface S\ninterface A : S\nclass B : S, A\n",
        "package demo\nopen class S\nclass A : S()\nclass B : S()\n",
    ] {
        assert!(found(types, code).is_empty(), "{types}");
    }
}

#[test]
fn an_object_branch_covers_the_object() {
    let types = "package demo\nsealed class S\nclass A : S()\nobject B : S()\n";
    let reported = found(types, "fun f(s: S) = when (s) { B -> 1 }");
    assert_eq!(reported.len(), 1);
    assert!(reported[0].message.contains("'is A'"));
}

#[test]
fn this_in_a_lambda_or_an_anonymous_function_is_not_judged() {
    let types = "package demo\n\nclass X\n";
    for open in ["o.run {", "run(o) {", "o.run(fun X.() {"] {
        let close = if open.ends_with("() {") { "})" } else { "}" };
        let body = |subject: &str| {
            format!("{types}fun Member.f(o: X, m: Member) {{\n    {open}\n        val x = when ({subject}) {{ is Member.Student -> 1 }}\n    {close}\n}}")
        };
        let code = body("this").replace("package demo\n\n", "");
        assert!(messages(&code).is_empty(), "{code}");
        // The same `when` is judged when the subject is not `this`.
        let code = body("m").replace("package demo\n\n", "");
        assert_eq!(messages(&code), vec![STAFF], "{code}");
    }
}
