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

fn fix_text(problem: &Problem) -> String {
    problem.data.as_ref().expect("data")["fixes"][0]["modCommandData"]["edits"][0]["text"]
        .as_str()
        .expect("text")
        .to_owned()
}

#[test]
fn an_is_check_that_gives_the_value_or_another_is_an_elvis() {
    let found = found(
        "package demo\n\nfun show(base: Base): Base {\n    val result =\n        if (base is Child) {\n            base\n        } else {\n            Base(base.name)\n        }\n    return result\n}\n",
    );
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].message, "If-Then foldable to '?:'");
    assert_eq!(found[0].at.line, 4);
    assert_eq!(fix_text(&found[0]), "base as? Child ?: Base(base.name)");
}

#[test]
fn a_negated_check_with_the_value_last_is_an_elvis() {
    let found = found(
        "package demo\n\nfun show(base: Base): Base {\n    return if (base !is Child) Base(1) else base\n}\n",
    );
    assert_eq!(found.len(), 1);
    assert_eq!(fix_text(&found[0]), "base as? Child ?: Base(1)");
}

#[test]
fn an_if_that_gives_another_value_is_not_an_elvis() {
    let found = found(
        "package demo\n\nfun show(base: Base): Base {\n    return if (base is Child) Base(2) else Base(1)\n}\n",
    );
    assert!(found.is_empty());
}

#[test]
fn an_if_used_as_a_statement_is_not_judged() {
    let found = found(
        "package demo\n\nfun show(base: Base) {\n    if (base is Child) base else Base(1)\n}\n",
    );
    assert!(found.is_empty());
}

#[test]
fn the_stamp_is_the_one_the_kotlin_lsp_gives() {
    let text = "package com.demo\n\nfun show(outer: List<Int>, inner: List<Int>) {\n    outer.forEach { inner.forEach { println(it) } }\n}\n";
    assert_eq!(stamp(text), -9049597769335068887);
}

#[test]
fn an_is_check_on_a_generic_type_is_an_elvis() {
    let found = found(
        "package demo\n\nfun show(context: Group<T>): Group<T> {\n    val chain =\n        if (context is Chain<T>) {\n            context\n        } else {\n            Chain(context.subject)\n        }\n    return chain\n}\n",
    );
    assert_eq!(found.len(), 1);
    assert_eq!(fix_text(&found[0]), "context as? Chain<T> ?: Chain(context.subject)");
}

#[test]
fn an_is_check_on_a_val_of_the_class_is_an_elvis() {
    let found = found(
        "package demo\n\nclass Builder<T>(private val context: Group<T>) {\n    fun show(): Group<T> {\n        val chain =\n            if (context is Chain<T>) {\n                context\n            } else {\n                Chain(context.subject)\n            }\n        return chain\n    }\n}\n",
    );
    assert_eq!(found.len(), 1);
    assert_eq!(fix_text(&found[0]), "context as? Chain<T> ?: Chain(context.subject)");
}

#[test]
fn an_is_check_on_a_var_of_the_class_is_not_an_elvis() {
    let found = found(
        "package demo\n\nclass Builder(private var context: Group) {\n    fun show(): Group {\n        val chain =\n            if (context is Chain) {\n                context\n            } else {\n                Chain(context.subject)\n            }\n        return chain\n    }\n}\n",
    );
    assert!(found.is_empty());
}

#[test]
fn an_is_check_on_a_class_val_shadowed_in_the_function_is_not_an_elvis() {
    let found = found(
        "package demo\n\nclass Builder(private val context: Group) {\n    fun show(): Group {\n        val context = other()\n        val chain =\n            if (context is Chain) {\n                context\n            } else {\n                Chain(context.subject)\n            }\n        return chain\n    }\n}\n",
    );
    assert!(found.is_empty());
}
