//! What the Kotlin compiler reports of a call, worded as the Kotlin LSP
//! words it: `Unresolved reference 'x' on receiver of type 'T'.`,
//! `No value passed for parameter 'p'.`, and the inspection that warns of an
//! implicit `it` hiding the one of an enclosing lambda.

use super::abstract_members;
use super::deprecated;
use super::if_empty;
use super::if_then_elvis;
use super::if_then_elvis::{UPDATE_FILE_TEXT, offset, stamp};
use super::inference::kotlin_written;
use super::java_calls;
use super::redeclared;
use super::redundant_upper_bound;
use super::unused_receiver;
use super::when_exhaustive;
use crate::feature::Problem;
use crate::feature::semantic::{
    CallProblem, FileView, INT_PLUS, NoApplicable, ShadowedImplicitParameter, Snapshot,
    ValueMismatch,
};
use crate::parser::Position;
use serde_json::{Value, json};

pub(super) fn problems(snapshot: &Snapshot, file: &FileView) -> Vec<Problem> {
    let mut found: Vec<Problem> = snapshot
        .call_problems(file)
        .into_iter()
        .chain(snapshot.unresolved_annotations(file))
        .chain(snapshot.unknown_enum_entries(file))
        .map(|reported| {
            let (code, message) = match reported.problem {
                CallProblem::UnresolvedOn { receiver } => {
                    let written = without_packages(receiver.trim());
                    (
                        "UNRESOLVED_REFERENCE",
                        format!(
                            "Unresolved reference '{}' on receiver of type '{written}'.",
                            reported.name
                        ),
                    )
                }
                CallProblem::UnresolvedOnBound {
                    bound,
                    function,
                    parameters,
                } => (
                    "UNRESOLVED_REFERENCE",
                    format!(
                        "Unresolved reference '{}' on receiver of type '{}'.",
                        reported.name,
                        bound_of_type_parameter(&bound, &function, &parameters)
                    ),
                ),
                CallProblem::Unresolved => (
                    "UNRESOLVED_REFERENCE",
                    format!("Unresolved reference '{}'.", reported.name),
                ),
                CallProblem::UnresolvedIt => (
                    "UNRESOLVED_REFERENCE",
                    "Unresolved reference 'it'.".to_owned(),
                ),
                CallProblem::CannotInferParameter => (
                    "CANNOT_INFER_VALUE_PARAMETER_TYPE",
                    format!(
                        "Cannot infer type for value parameter '{}'. Specify it explicitly.",
                        reported.name
                    ),
                ),
                CallProblem::CannotInferResult => (
                    "CANNOT_INFER_PARAMETER_TYPE",
                    "Cannot infer type for type parameter 'R'. Specify it explicitly.".to_owned(),
                ),
                CallProblem::CannotInferType { parameter, of } => (
                    "CANNOT_INFER_PARAMETER_TYPE",
                    match of {
                        Some(function) => format!(
                            "Cannot infer type for type parameter '{parameter}' (of '{function}'). Specify it explicitly."
                        ),
                        None => format!(
                            "Cannot infer type for type parameter '{parameter}'. Specify it explicitly."
                        ),
                    },
                ),
                CallProblem::MissingParameter { name } => (
                    "NO_VALUE_FOR_PARAMETER",
                    format!("No value passed for parameter '{name}'."),
                ),
                CallProblem::MissingReceiver { receiver } => (
                    "NO_VALUE_FOR_PARAMETER",
                    format!(
                        "No value passed for parameter 'p1' of type '{}'.",
                        without_packages(receiver.trim())
                    ),
                ),
                CallProblem::TooManyArguments { signature } => (
                    "TOO_MANY_ARGUMENTS",
                    format!("Too many arguments for '{signature}'."),
                ),
            };
            Problem {
                at: reported.at,
                end: reported.end,
                code,
                message,
                warning: false,
                unnecessary: false,
                data: None,
            }
        })
        .chain(
            snapshot
                .return_mismatches(file)
                .into_iter()
                .map(|found| mismatch("RETURN_TYPE_MISMATCH", "Return type", found)),
        )
        .chain(
            snapshot
                .default_mismatches(file)
                .into_iter()
                .map(|found| mismatch("INITIALIZER_TYPE_MISMATCH", "Initializer type", found)),
        )
        .chain(
            snapshot
                .assignment_mismatches(file)
                .into_iter()
                .map(|found| Problem {
                    at: found.at,
                    end: found.end,
                    code: "ASSIGNMENT_TYPE_MISMATCH",
                    message: format!(
                        "Assignment type mismatch: actual type is '{}', but '{}' was expected.",
                        kotlin_written(&found.actual),
                        without_packages(&found.expected)
                    ),
                    warning: false,
                    unnecessary: false,
                    data: None,
                }),
        )
        .chain(
            snapshot
                .plus_assign_mismatches(file)
                .into_iter()
                .map(none_applicable),
        )
        .chain(
            snapshot
                .shadowed_implicit_parameters(file)
                .into_iter()
                .map(|shadowed| Problem {
                    at: shadowed.at,
                    end: shadowed.end,
                    code: "NestedLambdaShadowedImplicitParameter",
                    message: "Implicit parameter 'it' of enclosing lambda is shadowed".to_owned(),
                    warning: true,
                    unnecessary: false,
                    data: Some(explicit_parameter_fixes(file, &shadowed)),
                }),
        )
        .chain(abstract_members::problems(snapshot, file))
        .chain(java_calls::problems(snapshot, file))
        .chain(redeclared::problems(snapshot, file))
        .chain(deprecated::problems(snapshot, file))
        .chain(if_empty::problems(snapshot, file))
        .chain(when_exhaustive::problems(snapshot, file))
        .chain(if_then_elvis::problems(file))
        .chain(redundant_upper_bound::problems(file))
        .collect();
    // The Kotlin LSP runs this inspection only on a file with an error.
    if found.iter().any(|problem| !problem.warning) || abstract_members::has_error(&file.tree) {
        found.extend(unused_receiver::problems(file));
    }
    found
}

/// The two fixes the Kotlin LSP offers for a hidden `it`: name the `it` of
/// the inner lambda, or name the one of the outer lambda. Each inserts
/// ` it ->` after the `{` and selects the new name.
fn explicit_parameter_fixes(file: &FileView, shadowed: &ShadowedImplicitParameter) -> Value {
    let uri = file.uri.to_string();
    let stamp = stamp(&file.text).to_string();
    let fix = |name: &str, brace: Position| {
        let after = offset(&file.text, brace) + 1;
        json!({
            "modCommandData": {
                "commands": [
                    {
                        "edits": [{"from": after, "text": " it ->", "to": after}],
                        "fileUrl": uri,
                        "kind": UPDATE_FILE_TEXT,
                    },
                    {
                        "caret": after + 1,
                        "fileUrl": uri,
                        "kind": "com.jetbrains.ls.kotlinLsp.requests.core.ModCommandData.Navigate",
                        "selectionEnd": after + 3,
                        "selectionStart": after + 1,
                    },
                ],
                "kind": "com.jetbrains.ls.kotlinLsp.requests.core.ModCommandData.Composite",
            },
            "name": name,
            "stamps": {uri.clone(): stamp.clone()},
        })
    };
    json!({
        "diagnosticSource": {"name": "inspection"},
        "fixes": [
            fix("Replace 'it' with explicit parameter", shadowed.inner),
            fix("Add explicit parameter name to outer lambda", shadowed.outer),
        ],
    })
}

/// The `plus` candidates of `Int`, each with the argument it cannot take.
fn none_applicable(found: NoApplicable) -> Problem {
    let actual = kotlin_written(&found.actual);
    let candidates: Vec<String> = INT_PLUS
        .iter()
        .map(|(parameter, result)| {
            format!(
                "fun plus(other: {parameter}): {result}:\n  Argument type mismatch: actual type is '{actual}', but '{parameter}' was expected."
            )
        })
        .collect();
    Problem {
        at: found.at,
        end: found.end,
        code: "NONE_APPLICABLE",
        message: format!(
            "None of the following candidates is applicable:\n\n{}",
            candidates.join("\n\n")
        ),
        warning: false,
        unnecessary: false,
        data: None,
    }
}

/// `Return type mismatch: expected 'Int', actual 'String'.`
fn mismatch(code: &'static str, what: &str, found: ValueMismatch) -> Problem {
    Problem {
        at: found.at,
        end: found.end,
        code,
        message: format!(
            "{what} mismatch: expected '{}', actual '{}'.",
            without_packages(&found.expected),
            kotlin_written(&found.actual)
        ),
        warning: false,
        unnecessary: false,
        data: None,
    }
}

/// A type as the Kotlin compiler words it in a message: `java.io.File` is
/// `File`, `Map<kotlin.String, java.util.List<Int>>` is `Map<String, List<Int>>`.
/// A package is the lowercase segments in front of a type's name.
fn without_packages(written: &str) -> String {
    let mut text = String::new();
    let mut word = String::new();
    for character in written.chars() {
        if character.is_alphanumeric() || character == '_' {
            word.push(character);
            continue;
        }
        if !(character == '.' && word.starts_with(char::is_lowercase)) {
            text.push_str(&word);
            text.push(character);
        }
        word.clear();
    }
    text.push_str(&word);
    text
}

/// A type parameter's bound as the Kotlin compiler writes it in a message:
/// each type parameter in it followed by the function it is of,
/// `Comparable<T (of fun <T : Comparable<T>> same)>`.
fn bound_of_type_parameter(
    bound: &str,
    function: &str,
    parameters: &[(String, Option<String>)],
) -> String {
    let listed: Vec<String> = parameters
        .iter()
        .map(|(name, bound)| match bound {
            Some(bound) => format!("{name} : {bound}"),
            None => name.clone(),
        })
        .collect();
    let owner = format!("fun <{}> {function}", listed.join(", "));
    let mut written = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, written: &mut String| {
        if parameters.iter().any(|(name, _)| name == word) {
            written.push_str(&format!("{word} (of {owner})"));
        } else {
            written.push_str(word);
        }
        word.clear();
    };
    for character in bound.chars() {
        if character.is_alphanumeric() || character == '_' {
            word.push(character);
        } else {
            flush(&mut word, &mut written);
            written.push(character);
        }
    }
    flush(&mut word, &mut written);
    written
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feature::semantic::{FileView, Snapshot};
    use crate::language::Language;
    use crate::parser::syntax;
    use std::sync::Arc;
    use tower_lsp::lsp_types::Url;

    fn problems_of(text: &str) -> Vec<(String, String, u32, u32)> {
        let uri = Url::parse("file:///demo/Main.kt").expect("a url");
        let tree = syntax(Language::Kotlin).tree(text);
        let file = FileView {
            uri: uri.clone(),
            language: Language::Kotlin,
            text: Arc::new(text.to_owned()),
            tree: Arc::new(tree),
            library: false,
        };
        let snapshot = Snapshot::new(vec![file.clone()]);
        let view = snapshot.file(&uri).expect("the file");
        problems(&snapshot, view)
            .into_iter()
            .map(|problem| {
                (
                    problem.code.to_owned(),
                    problem.message,
                    problem.at.line,
                    problem.at.column,
                )
            })
            .collect()
    }

    #[test]
    fn a_name_nothing_declares_is_unresolved_on_the_implicit_it_of_a_concrete_type() {
        let found = problems_of(
            "package com.demo\n\nclass Pile\n\nclass Builder<T> {\n    fun assertThat(description: String, assertion: (T) -> Boolean): Builder<T> = this\n}\n\nfun Builder<Pile>.isEmpty(): Builder<Pile> = assertThat(\"empty\") { it.isEmptyMissing() }\n",
        );
        assert_eq!(
            found,
            vec![(
                "UNRESOLVED_REFERENCE".to_owned(),
                "Unresolved reference 'isEmptyMissing' on receiver of type 'Pile'.".to_owned(),
                8,
                70
            )]
        );
    }

    #[test]
    fn an_extension_that_never_reads_its_receiver_is_unused_only_in_a_file_with_an_error() {
        let text = "package demo\n\nclass Builder<T>\n\nfun <T> Builder<T>.pass() {}\n\nval <T> Builder<T>.size: Int\n    get() = TODO()\n\nfun <T> Builder<T>.read() = this\n";
        assert!(problems_of(text).is_empty());
        let found = problems_of(&format!("{text}\nfun run(box: Builder<Int>) = box.missing()\n"));
        let unused: Vec<_> = found
            .iter()
            .filter(|(code, ..)| code == "UnusedReceiverParameter")
            .map(|(_, _, line, column)| (*line, *column))
            .collect();
        assert_eq!(unused, vec![(4, 8), (6, 8)], "{found:?}");
    }

    #[test]
    fn a_name_nothing_declares_is_unresolved_on_the_receivers_type() {
        let found = problems_of(
            "package demo\n\nclass Node\n\nclass Group(val children: Pile<Node>)

class Pile<T>\n\nfun run(group: Group) {\n    group.children.allMissing { it }\n}\n",
        );
        assert_eq!(
            found,
            vec![
                (
                    "UNRESOLVED_REFERENCE".to_owned(),
                    "Unresolved reference 'allMissing' on receiver of type 'Pile<Node>'."
                        .to_owned(),
                    9,
                    19
                ),
                (
                    "UNRESOLVED_REFERENCE".to_owned(),
                    "Unresolved reference 'it'.".to_owned(),
                    9,
                    32
                ),
            ]
        );
    }

    #[test]
    fn a_name_nothing_declares_is_unresolved_on_this_of_a_plain_class() {
        let found = problems_of(
            "package com.demo\n\nclass AssertionBuilder(val subject: String) {\n    fun check(block: AssertionBuilder.() -> Unit): AssertionBuilder =\n        this.applyMissing(block)\n}\n",
        );
        assert_eq!(
            found,
            vec![(
                "UNRESOLVED_REFERENCE".to_owned(),
                "Unresolved reference 'applyMissing' on receiver of type 'AssertionBuilder'."
                    .to_owned(),
                4,
                13
            )]
        );
    }

    #[test]
    fn a_name_nothing_declares_is_unresolved_on_this_of_a_generic_class() {
        let found = problems_of(
            "package com.demo\n\nclass AssertionBuilder<T>(val subject: T) {\n    fun check(block: AssertionBuilder<T>.() -> Unit): AssertionBuilder<T> =\n        this.applyMissing(block)\n}\n",
        );
        assert_eq!(
            found,
            vec![(
                "UNRESOLVED_REFERENCE".to_owned(),
                "Unresolved reference 'applyMissing' on receiver of type 'AssertionBuilder<T (of class AssertionBuilder<T>)>'."
                    .to_owned(),
                4,
                13
            )]
        );
    }

    #[test]
    fn a_member_of_this_that_exists_is_not_reported_on_this() {
        // An inherited member, an extension and a member of a lambda receiver
        // all exist: none of them is reported.
        let found = problems_of(
            "package demo\n\nopen class Base {\n    fun inherited() {}\n}\n\nclass Child : Base() {\n    fun run() {\n        this.inherited()\n        this.grow()\n    }\n}\n\nfun Child.grow() {}\n\nclass Other {\n    fun ok() {}\n}\n\nfun Child.with(block: Other.() -> Unit) {}\n\nfun Child.lambda() {\n    this.with { this.ok() }\n}\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_name_nothing_declares_is_unresolved_on_this_of_a_lambda_receiver() {
        let found = problems_of(
            "package demo\n\nclass Other {\n    fun ok() {}\n}\n\nfun Other.with(block: Other.() -> Unit) {\n    ok()\n}\n\nfun run(other: Other) {\n    other.with { this.missingOnOther() }\n}\n",
        );
        assert_eq!(
            found,
            vec![(
                "UNRESOLVED_REFERENCE".to_owned(),
                "Unresolved reference 'missingOnOther' on receiver of type 'Other'.".to_owned(),
                11,
                22
            )]
        );
    }

    #[test]
    fn a_safe_call_on_a_nullable_star_projection_names_the_type_without_its_question_mark() {
        let found = problems_of(
            "package demo\n\ninterface Group<S>\n\nclass Subject<S>(val parent: Group<*>?) {\n    init {\n        parent?.appendMissing(this)\n    }\n}\n",
        );
        assert_eq!(
            found,
            vec![(
                "UNRESOLVED_REFERENCE".to_owned(),
                "Unresolved reference 'appendMissing' on receiver of type 'Group<*>'.".to_owned(),
                6,
                16
            )]
        );
    }

    #[test]
    fn a_plain_call_on_a_nullable_is_another_error_and_is_not_judged() {
        let found = problems_of(
            "package demo\n\ninterface Group<S>\n\nclass Subject<S>(val parent: Group<*>?) {\n    init {\n        parent.appendMissing(this)\n    }\n}\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn the_lambda_of_a_call_on_an_unresolved_result_has_no_it() {
        let found = problems_of(
            "package demo\n\nclass Node\n\nclass Pile<T>\n\nclass Group(val children: Pile<Node>) {\n    val all: Boolean\n        get() = children.mapMissing { it }.thenMissing { it }.other { it }\n}\n",
        );
        let mut lines: Vec<(&str, u32, u32)> = found
            .iter()
            .map(|(_, message, line, column)| (message.as_str(), *line, *column))
            .collect();
        lines.sort_by_key(|(_, line, column)| (*line, *column));
        assert_eq!(
            lines,
            vec![
                (
                    "Unresolved reference 'mapMissing' on receiver of type 'Pile<Node>'.",
                    8,
                    25
                ),
                ("Unresolved reference 'it'.", 8, 38),
                ("Unresolved reference 'it'.", 8, 57),
                ("Unresolved reference 'it'.", 8, 70),
            ]
        );
    }

    #[test]
    fn a_lambda_parameter_of_a_member_called_on_an_extension_receiver_has_its_type_argument() {
        let found = problems_of(
            "package demo\n\nclass Node\n\nclass Pile<T>\n\nclass Builder<T> {\n    fun <E> assert(expected: E, block: (T) -> Unit): Builder<T> = this\n}\n\ninfix fun Builder<Pile<Node>>.hasSize(expected: Int): Builder<Pile<Node>> =\n    assert(expected) { subject ->\n        subject.sizeMissing()\n    }\n",
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].1,
            "Unresolved reference 'sizeMissing' on receiver of type 'Pile<Node>'."
        );
    }

    #[test]
    fn a_lambda_parameter_of_a_generic_function_names_its_type_parameters() {
        let found = problems_of(
            "package demo\n\nsealed class Either<out A, out B>\n\nclass Builder<T>\n\nfun <T> Builder<T>.check(block: (T) -> Unit) { this }\n\nfun <L, R> Builder<Either<L, R>>.isLeft() =\n    check { subject ->\n        subject.isRightMissing()\n    }\n",
        );
        assert_eq!(
            found,
            vec![(
                "UNRESOLVED_REFERENCE".to_owned(),
                "Unresolved reference 'isRightMissing' on receiver of type 'Either<L (of fun <L, R> Builder<Either<L, R>>.isLeft), R (of fun <L, R> Builder<Either<L, R>>.isLeft)>'.".to_owned(),
                10,
                16
            )]
        );
    }

    #[test]
    fn a_receiver_smart_cast_to_an_intersection_names_both_types() {
        let found = problems_of(r#"package com.demo

import kotlin.contracts.ExperimentalContracts
import kotlin.contracts.contract

sealed class Either<out A, out B> {
    class Left<out A>(val value: A) : Either<A, Nothing>()
    class Right<out B>(val value: B) : Either<Nothing, B>()

    @OptIn(ExperimentalContracts::class)
    fun isLeft(): Boolean {
        contract {
            returns(true) implies (this@Either is Left<A>)
            returns(false) implies (this@Either is Right<B>)
        }
        return this is Left<A>
    }

    @OptIn(ExperimentalContracts::class)
    fun isRight(): Boolean {
        contract {
            returns(true) implies (this@Either is Right<B>)
            returns(false) implies (this@Either is Left<A>)
        }
        return this is Right<B>
    }

    fun isLeft(predicate: (A) -> Boolean): Boolean = this is Left<A> && predicate(value)

    fun isRight(predicate: (B) -> Boolean): Boolean = this is Right<B> && predicate(value)
}

class Builder<T> {
    fun assert(description: String, block: (T) -> Unit): Builder<T> = this
}

@Suppress("UNCHECKED_CAST")
fun <L, R> Builder<Either<L, R>>.isLeft() =
    assert("should be Left") { subject ->
        when {
            subject.isRight() -> {}
            subject.isLeftMissing() -> {}
        }
    } as Builder<Either.Left<L>>
"#);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(
            found[0].1,
            "Unresolved reference 'isLeftMissing' on receiver of type 'Either.Left<A (of class Either<out A, out B>)> & Either<L (of fun <L, R> Builder<Either<L, R>>.isLeft), R (of fun <L, R> Builder<Either<L, R>>.isLeft)>'."
        );
    }

    #[test]
    fn a_member_of_a_part_of_an_intersection_is_not_reported() {
        for text in [r#"package com.demo

import kotlin.contracts.ExperimentalContracts
import kotlin.contracts.contract

sealed class Either<out A, out B> {
    class Left<out A>(val value: A) : Either<A, Nothing>()
    class Right<out B>(val value: B) : Either<Nothing, B>()

    @OptIn(ExperimentalContracts::class)
    fun isLeft(): Boolean {
        contract {
            returns(true) implies (this@Either is Left<A>)
            returns(false) implies (this@Either is Right<B>)
        }
        return this is Left<A>
    }

    @OptIn(ExperimentalContracts::class)
    fun isRight(): Boolean {
        contract {
            returns(true) implies (this@Either is Right<B>)
            returns(false) implies (this@Either is Left<A>)
        }
        return this is Right<B>
    }

    fun isLeft(predicate: (A) -> Boolean): Boolean = this is Left<A> && predicate(value)

    fun isRight(predicate: (B) -> Boolean): Boolean = this is Right<B> && predicate(value)
}

class Builder<T> {
    fun assert(description: String, block: (T) -> Unit): Builder<T> = this
}

@Suppress("UNCHECKED_CAST")
fun <L, R> Builder<Either<L, R>>.isLeft() =
    assert("should be Left") { subject ->
        when {
            subject.isRight() -> {}
            subject.value() -> {}
        }
    } as Builder<Either.Left<L>>
"#, r#"package com.demo

import kotlin.contracts.ExperimentalContracts
import kotlin.contracts.contract

sealed class Either<out A, out B> {
    class Left<out A>(val value: A) : Either<A, Nothing>()
    class Right<out B>(val value: B) : Either<Nothing, B>()

    @OptIn(ExperimentalContracts::class)
    fun isLeft(): Boolean {
        contract {
            returns(true) implies (this@Either is Left<A>)
            returns(false) implies (this@Either is Right<B>)
        }
        return this is Left<A>
    }

    @OptIn(ExperimentalContracts::class)
    fun isRight(): Boolean {
        contract {
            returns(true) implies (this@Either is Right<B>)
            returns(false) implies (this@Either is Left<A>)
        }
        return this is Right<B>
    }

    fun isLeft(predicate: (A) -> Boolean): Boolean = this is Left<A> && predicate(value)

    fun isRight(predicate: (B) -> Boolean): Boolean = this is Right<B> && predicate(value)
}

class Builder<T> {
    fun assert(description: String, block: (T) -> Unit): Builder<T> = this
}

@Suppress("UNCHECKED_CAST")
fun <L, R> Builder<Either<L, R>>.isLeft() =
    assert("should be Left") { subject ->
        when {
            subject.isRight() -> {}
            subject.isRight() -> {}
        }
    } as Builder<Either.Left<L>>
"#] {
            let found = problems_of(text);
            assert!(found.is_empty(), "{found:?}");
        }
    }

    #[test]
    fn a_package_is_left_out_of_a_type_in_a_message() {
        assert_eq!(without_packages("java.io.File"), "File");
        assert_eq!(
            without_packages("Map<kotlin.String, java.util.List<Int>>"),
            "Map<String, List<Int>>"
        );
        assert_eq!(without_packages("Map.Entry<K, V>"), "Map.Entry<K, V>");
    }

    #[test]
    fn a_type_parameter_in_a_bound_names_its_function() {
        assert_eq!(
            bound_of_type_parameter(
                "Comparable<T>",
                "same",
                &[("T".to_owned(), Some("Comparable<T>".to_owned()))]
            ),
            "Comparable<T (of fun <T : Comparable<T>> same)>"
        );
    }

    #[test]
    fn a_call_without_a_receiver_is_not_judged_without_the_standard_library() {
        let found = problems_of("package demo\n\nfun run() {\n    missing(1)\n}\n");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_member_the_type_has_is_not_reported() {
        let found = problems_of(
            "package demo\n\nclass Box(val size: Int) {\n    fun open() {}\n}\n\nfun run(box: Box) {\n    box.open()\n}\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_parameter_nothing_is_passed_for_is_reported_at_the_call() {
        let found = problems_of(
            "package demo\n\nfun two(first: Int, second: Int, third: Int = 3) = first + second + third\n\nfun run() {\n    two(1)\n}\n",
        );
        assert_eq!(
            found,
            vec![(
                "NO_VALUE_FOR_PARAMETER".to_owned(),
                "No value passed for parameter 'second'.".to_owned(),
                5,
                4
            )]
        );
    }

    #[test]
    fn a_function_type_with_a_receiver_called_without_one_is_reported() {
        let found = problems_of(
            "package demo\n\ninterface ExpectationBuilder\n\nfun expect(block: ExpectationBuilder.() -> Unit) {\n    block()\n}\n",
        );
        assert_eq!(
            found,
            vec![(
                "NO_VALUE_FOR_PARAMETER".to_owned(),
                "No value passed for parameter 'p1' of type 'ExpectationBuilder'.".to_owned(),
                5,
                4
            )]
        );
    }

    #[test]
    fn a_function_type_with_a_receiver_has_its_receiver_in_scope_where_one_is_legal() {
        // Kotlin spec, function types: an implicit receiver of the type
        // (a class, a lambda with a receiver, an extension) supplies it.
        let inside_class = problems_of(
            "package demo\n\ninterface ExpectationBuilder\n\nclass Suite : ExpectationBuilder {\n    fun expect(block: ExpectationBuilder.() -> Unit) {\n        block()\n    }\n}\n",
        );
        assert!(inside_class.is_empty(), "{inside_class:?}");
        let inside_apply = problems_of(
            "package demo\n\ninterface ExpectationBuilder\n\nfun <T> T.apply(block: T.() -> Unit): T = this\n\nfun expect(block: ExpectationBuilder.() -> Unit, other: ExpectationBuilder) {\n    other.apply {\n        block()\n    }\n}\n",
        );
        assert!(inside_apply.is_empty(), "{inside_apply:?}");
        let inside_extension = problems_of(
            "package demo\n\ninterface ExpectationBuilder\n\nfun ExpectationBuilder.expect(block: ExpectationBuilder.() -> Unit) {\n    block()\n}\n",
        );
        assert!(inside_extension.is_empty(), "{inside_extension:?}");
    }

    #[test]
    fn a_function_type_with_a_receiver_in_a_lambda_of_an_unresolved_call_is_reported() {
        let found = problems_of(
            "package demo\n\ninterface ExpectationBuilder\n\nclass DefaultExpectationBuilder : ExpectationBuilder\n\nfun expect(builder: DefaultExpectationBuilder, block: ExpectationBuilder.() -> Unit) {\n    builder.applyMissing {\n        block()\n    }\n}\n",
        );
        assert_eq!(
            found,
            vec![
                (
                    "UNRESOLVED_REFERENCE".to_owned(),
                    "Unresolved reference 'applyMissing' on receiver of type 'DefaultExpectationBuilder'."
                        .to_owned(),
                    7,
                    12
                ),
                (
                    "NO_VALUE_FOR_PARAMETER".to_owned(),
                    "No value passed for parameter 'p1' of type 'ExpectationBuilder'.".to_owned(),
                    8,
                    8
                )
            ]
        );
    }

    #[test]
    fn a_function_type_with_a_receiver_in_a_lambda_without_one_is_reported() {
        let found = problems_of(
            "package demo\n\ninterface ExpectationBuilder\n\nfun go(action: () -> Unit) = action()\n\nfun expect(block: ExpectationBuilder.() -> Unit) {\n    go {\n        block()\n    }\n}\n",
        );
        assert_eq!(
            found,
            vec![(
                "NO_VALUE_FOR_PARAMETER".to_owned(),
                "No value passed for parameter 'p1' of type 'ExpectationBuilder'.".to_owned(),
                8,
                8
            )]
        );
    }

    #[test]
    fn a_function_type_with_a_receiver_in_a_class_that_is_not_a_subtype_is_reported() {
        let found = problems_of(
            "package demo\n\ninterface ExpectationBuilder\n\nclass Other {\n    fun expect(block: ExpectationBuilder.() -> Unit) {\n        block()\n    }\n}\n",
        );
        assert_eq!(
            found,
            vec![(
                "NO_VALUE_FOR_PARAMETER".to_owned(),
                "No value passed for parameter 'p1' of type 'ExpectationBuilder'.".to_owned(),
                6,
                8
            )]
        );
    }

    #[test]
    fn a_default_a_vararg_or_a_name_leaves_nothing_missing() {
        let found = problems_of(
            "package demo\n\nfun many(first: Int, vararg rest: Int, last: Int = 0) = first\n\nfun named(first: Int, second: Int) = first\n\nfun run() {\n    many(1)\n    named(second = 2, first = 1)\n}\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn an_overloaded_function_is_not_judged() {
        let found = problems_of(
            "package demo\n\nfun pick(first: Int) = first\n\nfun pick(first: Int, second: Int) = first\n\nfun run() {\n    pick(1)\n}\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_member_an_anonymous_object_inherits_is_found() {
        let text = "package demo\n\ninterface Node { val children: List<Node> }\n\nabstract class Compound : Node {\n    override val children: List<Node> = listOf()\n}\n\nfun make(): Node =\n    object : Compound() {\n        val failed: Boolean\n            get() = children.size > 0\n    }\n";
        let uri = Url::parse("file:///demo/Main.kt").expect("a url");
        let tree = syntax(Language::Kotlin).tree(text);
        let file = FileView {
            uri: uri.clone(),
            language: Language::Kotlin,
            text: Arc::new(text.to_owned()),
            tree: Arc::new(tree),
            library: false,
        };
        let snapshot = Snapshot::new(vec![file]);
        let found = snapshot.definition_at(
            &uri,
            crate::parser::Position {
                line: 11,
                column: 24,
            },
        );
        assert!(found.is_some(), "no definition");
    }

    #[test]
    fn an_extension_written_in_the_file_is_not_unresolved() {
        let found = problems_of(
            "package demo\n\nclass Node\n\nclass Group(val children: Pile<Node>)\n\nclass Pile<T>\n\nprivate fun Group.shout() {}\n\nfun run(group: Group) {\n    group.shout()\n    group.children.shout()\n}\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_class_with_a_secondary_constructor_or_a_vararg_is_not_judged() {
        let found = problems_of(
            "package demo\n\nclass Box(val first: Int, val second: Int) {\n    constructor(only: Int) : this(only, only)\n}\n\nannotation class Tag(val text: String, vararg val more: String)\n\nfun run() {\n    Box(1)\n    Tag(\"a\")\n}\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    const BOX: &str = "class Box(val size: Int) {\n    fun open(block: (Int) -> Boolean) {}\n}\n\n";

    #[test]
    fn a_lambda_parameter_of_an_unresolved_call_cannot_be_inferred() {
        let found = problems_of(&format!(
            "{BOX}fun run(box: Box) {{\n    box.missing {{ size -> size > 1 }}\n}}\n"
        ));
        assert!(
            found.iter().any(|(code, message, line, column)| {
                code == "CANNOT_INFER_VALUE_PARAMETER_TYPE"
                    && message
                        == "Cannot infer type for value parameter 'size'. Specify it explicitly."
                    && (*line, *column) == (5, 18)
            }),
            "{found:?}"
        );
    }

    fn uninferred_at(found: &[(String, String, u32, u32)]) -> Vec<(String, u32, u32)> {
        found
            .iter()
            .filter(|(code, ..)| code == "CANNOT_INFER_PARAMETER_TYPE")
            .map(|(_, message, line, column)| (message.clone(), *line, *column))
            .collect()
    }

    #[test]
    fn a_let_on_a_resolved_receiver_or_a_var_is_left_alone() {
        let resolved = problems_of(
            "package com.demo\n\nclass Builder<T>(val subject: T) {\n    fun ok(): Builder<T> = this\n}\n\nfun <T> expectThat(subject: T): Builder<T> = Builder(subject)\n\nfun describe(value: String): String =\n    expectThat(value).ok().let { value }\n",
        );
        assert!(uninferred_at(&resolved).is_empty(), "{resolved:?}");
        let var = problems_of(
            "package demo\n\nclass Builder<T>(val subject: T)\n\nfun <T> expectThat(subject: T): Builder<T> = Builder(subject)\n\nfun describe(value: String): String {\n    var result = expectThat(value).applyMissing { }\n    return result.let { value }\n}\n",
        );
        assert!(
            uninferred_at(&var).iter().all(|(_, line, _)| *line != 9),
            "{var:?}"
        );
    }

    const BUILDER: &str = "package demo\n\nclass Ctx<T>\n\nclass Builder<T>(val context: Ctx<T>, val mode: String)\n\nclass Strategy\n\n";

    #[test]
    fn a_constructor_of_an_unresolved_val_and_its_apply_cannot_infer_the_type() {
        let found = problems_of(&format!(
            "{BUILDER}fun run(strategy: Strategy) {{\n    val composed = strategy.appendMissing(1)\n    Builder(composed, \"x\").apply {{ }}\n}}\n"
        ));
        let uninferred = uninferred_at(&found);
        for expected in [
            ("Cannot infer type for type parameter 'T' (of 'class Builder<T>'). Specify it explicitly.", 10, 4),
            ("Cannot infer type for type parameter 'T' (of 'fun <T> T.apply'). Specify it explicitly.", 10, 27),
            ("Cannot infer type for type parameter 'T' (of 'fun <T> T.apply'). Specify it explicitly.", 10, 33),
        ] {
            let (message, line, column) = expected;
            assert!(
                uninferred
                    .iter()
                    .any(|(found, l, c)| found == message && *l == line && *c == column),
                "{uninferred:?}"
            );
        }
        assert_eq!(uninferred.len(), 3, "{uninferred:?}");
    }

    #[test]
    fn a_constructor_with_a_typed_argument_or_a_resolved_receiver_is_left_alone() {
        let typed = problems_of(&format!(
            "{BUILDER}fun run(strategy: Strategy) {{\n    val composed: Ctx<Int> = Ctx()\n    Builder(composed, \"x\").apply {{ }}\n}}\n"
        ));
        assert!(uninferred_at(&typed).is_empty(), "{typed:?}");
        let resolved = problems_of(&format!(
            "{BUILDER}fun run(strategy: Strategy) {{\n    val composed = strategy.appendMissing(1)\n    Builder(Ctx<Int>(), \"x\").apply {{ }}\n}}\n"
        ));
        assert!(uninferred_at(&resolved).is_empty(), "{resolved:?}");
    }

    #[test]
    fn a_workspace_apply_or_a_class_without_a_type_parameter_is_left_alone() {
        let own_apply = problems_of(&format!(
            "{BUILDER}fun <T> T.apply(block: T.() -> Unit): T = this\n\nfun run(strategy: Strategy) {{\n    val composed = strategy.appendMissing(1)\n    Builder(composed, \"x\").apply {{ }}\n}}\n"
        ));
        assert!(
            uninferred_at(&own_apply)
                .iter()
                .all(|(message, ..)| !message.contains("T.apply")),
            "{own_apply:?}"
        );
        let plain = problems_of(
            "package demo\n\nclass Ctx<T>\n\nclass Plain(val context: Ctx<Int>)\n\nclass Strategy\n\nfun run(strategy: Strategy) {\n    val composed = strategy.appendMissing(1)\n    Plain(composed).apply { }\n}\n",
        );
        assert!(uninferred_at(&plain).is_empty(), "{plain:?}");
    }

    #[test]
    fn a_let_of_a_workspace_function_is_left_alone() {
        let found = problems_of(
            "package demo\n\nclass Builder<T>(val subject: T)\n\nfun <T> expectThat(subject: T): Builder<T> = Builder(subject)\n\nfun <T, R> T.let(block: (T) -> R): R = block(this)\n\nfun describe(value: String): String =\n    expectThat(value).applyMissing { }.let { value }\n",
        );
        assert!(uninferred_at(&found).is_empty(), "{found:?}");
    }

    #[test]
    fn a_written_type_or_a_resolved_call_leaves_the_parameter_alone() {
        let typed = problems_of(&format!(
            "{BOX}fun run(box: Box) {{\n    box.missing {{ size: Int -> size > 1 }}\n}}\n"
        ));
        assert!(
            typed
                .iter()
                .all(|(code, ..)| code != "CANNOT_INFER_VALUE_PARAMETER_TYPE"),
            "{typed:?}"
        );
        let resolved = problems_of(&format!(
            "{BOX}fun run(box: Box) {{\n    box.open {{ size -> size > 1 }}\n}}\n"
        ));
        assert!(resolved.is_empty(), "{resolved:?}");
    }

    const SHELF: &str = "package demo\n\nclass Isbn\n\nclass Book\n\nopen class Item\n\nclass Disc : Item()\n\nclass Pile<T> {\n    fun same(): Pile<T> = this\n}\n\n";

    fn mismatches_of(functions: &str) -> Vec<String> {
        problems_of(&format!("{SHELF}{functions}\n"))
            .into_iter()
            .filter(|(code, ..)| code == "RETURN_TYPE_MISMATCH")
            .map(|(_, message, ..)| message)
            .collect()
    }

    #[test]
    fn a_default_of_an_unrelated_class_is_an_initializer_type_mismatch() {
        for parameters in [
            "class Shelf(val id: Isbn = Book())",
            "fun shelve(id: Isbn = Book()) {}",
            "fun shelve(first: Book, id: Isbn = Book(), last: Book) {}",
        ] {
            let found = problems_of(&format!("{SHELF}{parameters}\n"));
            let line = SHELF.lines().count() as u32;
            let column = parameters.find('=').expect("a default") as u32;
            let expected = (
                "INITIALIZER_TYPE_MISMATCH".to_owned(),
                "Initializer type mismatch: expected 'Isbn', actual 'Book'.".to_owned(),
                line,
                column,
            );
            assert_eq!(found, vec![expected], "{parameters}");
        }
    }

    #[test]
    fn a_default_that_may_be_of_the_parameter_type_is_not_reported() {
        for parameters in [
            "class Shelf(val item: Item = Disc(), val id: Isbn? = null)",
            "fun <Isbn> shelve(id: Isbn = Book()) {}",
            "fun <T> make(): T = TODO()\nfun shelve(id: Isbn = make()) {}",
            "fun shelve(vararg ids: Isbn = arrayOf()) {}",
            "fun shelve(id: Isbn, book: Book = Book()) {}",
            "fun shelve(id: Isbn, vararg books: Book = Book()) {}",
        ] {
            let found = problems_of(&format!("{SHELF}{parameters}\n"));
            let mismatched = found.iter().any(|(code, ..)| code.ends_with("MISMATCH"));
            assert!(!mismatched, "{parameters}: {found:?}");
        }
    }

    #[test]
    fn a_default_may_read_an_earlier_parameter() {
        let found = problems_of(&format!("{SHELF}fun shelve(a: Book, b: Book = a) {{}}\n"));
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_body_of_an_unrelated_class_is_a_return_type_mismatch() {
        assert_eq!(
            mismatches_of("fun ids(books: Pile<Book>): Pile<Isbn> = books.same()"),
            vec!["Return type mismatch: expected 'Pile<Isbn>', actual 'Pile<Book>'."]
        );
        assert_eq!(
            mismatches_of("fun id(): Isbn? = Book()"),
            vec!["Return type mismatch: expected 'Isbn?', actual 'Book'."]
        );
    }

    #[test]
    fn a_body_that_may_be_of_the_return_type_is_not_reported() {
        for functions in [
            "operator fun Book.plus(other: Book): Isbn = Isbn()\nfun <T, R> Pile<T>.convert(block: (T) -> R): Pile<R> = Pile()\nfun ids(books: Pile<Book>): Pile<Isbn> = books.convert { it + it }",
            "fun <R> wrap(value: Any): Pile<R> = Pile()\nfun ids(): Pile<Isbn> = wrap(Book())",
            "fun item(): Item = Disc()",
            "fun disc(items: Pile<Item>): Pile<Disc> = items.same()",
            "fun <Isbn> any(books: Pile<Book>): Pile<Isbn> = books.same()",
            "fun found(): Book? = null\nfun id(): Isbn = found()",
            "fun <T> make(): T = TODO()\nfun id(): Isbn = make()",
            "fun pick(a: Int): Book = Book()\nfun pick(a: String): Isbn = Isbn()\nfun id(): Isbn = pick(\"\")",
            "fun run(books: Pile<Book>): Pile<Isbn> {\n    return books.same()\n}",
        ] {
            assert!(mismatches_of(functions).is_empty(), "{functions}");
        }
    }

    #[test]
    fn a_number_assigned_to_a_class_it_is_not_is_an_assignment_type_mismatch() {
        let found = problems_of(&format!(
            "{SHELF}class Loan {{\n    var made: Book? = null\n    fun run() {{\n        made = 5\n    }}\n}}\n"
        ));
        let line = SHELF.lines().count() as u32 + 3;
        let made_at = 13;
        let expected = (
            "ASSIGNMENT_TYPE_MISMATCH".to_owned(),
            "Assignment type mismatch: actual type is 'Int', but 'Book?' was expected.".to_owned(),
            line,
            made_at,
        );
        assert_eq!(found, vec![expected]);
    }

    #[test]
    fn a_number_assigned_to_a_type_that_may_hold_it_is_not_reported() {
        for declaration in [
            "var made: Int = 0",
            "var made: Long = 0",
            "var made: Number = 0",
            "var made: Any? = null",
            "var made: Comparable<Int>? = null",
            "val made: Book? = null",
        ] {
            let found = problems_of(&format!(
                "{SHELF}class Loan {{\n    {declaration}\n    fun run() {{\n        made = 5\n    }}\n}}\n"
            ));
            let mismatched = found
                .iter()
                .any(|(code, ..)| code == "ASSIGNMENT_TYPE_MISMATCH");
            assert!(!mismatched, "{declaration}: {found:?}");
        }
    }

    #[test]
    fn a_local_is_not_in_scope_in_its_own_initializer() {
        // Kotlin spec, "Property declaration scopes": the `x` of the initializer
        // is unresolved, so its type is unknown and nothing is reported. It used
        // to find the declaration itself and overflowed the stack while
        // inferring the type of `x`. The test must finish without a stack overflow.
        let found = problems_of(
            "package demo\n\nclass Box\n\nfun run(box: Box) {\n    val x = x.foo { it }\n}\n",
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_same_name_in_its_own_initializer_sees_the_outer_local() {
        // The inner `x` is not in scope in its initializer, so the `x` there is
        // the outer local `Int`. No unresolved name is reported for it.
        let found = problems_of(
            "package demo\n\nfun use(value: Int) = value\n\nfun run() {\n    val x = 1\n    run { val x = use(x) }\n}\n",
        );
        assert!(
            !found
                .iter()
                .any(|(code, message, ..)| code == "UNRESOLVED_REFERENCE" && message.contains("'x'")),
            "{found:?}"
        );
    }
}
