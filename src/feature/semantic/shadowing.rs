//! The implicit `it` of a Kotlin lambda that is written inside another
//! lambda whose own implicit `it` is used: the inner one hides the outer
//! one. Each `it` of the inner lambda is reported. A lambda is judged to
//! declare `it` only where the function it is passed to says so, so a gap
//! in what is read is a missing report, never a false one.

use super::*;

/// Standard library functions whose trailing lambda takes one parameter
/// whatever the receiver is, so `it` is declared even where the receiver's
/// type is not read.
const ONE_PARAMETER: &[&str] = &[
    "let",
    "also",
    "takeIf",
    "takeUnless",
    "filter",
    "filterNot",
    "map",
    "mapNotNull",
    "flatMap",
    "forEach",
    "onEach",
    "any",
    "all",
    "none",
    "count",
    "first",
    "firstOrNull",
    "last",
    "lastOrNull",
    "find",
    "findLast",
    "takeWhile",
    "dropWhile",
    "partition",
    "groupBy",
    "associateBy",
    "associateWith",
    "sortedBy",
    "sortedByDescending",
    "maxBy",
    "minBy",
    "maxByOrNull",
    "minByOrNull",
    "sumOf",
    "distinctBy",
    "indexOfFirst",
    "indexOfLast",
    "joinToString",
];

/// An `it` that hides the `it` of an enclosing lambda.
pub struct ShadowedImplicitParameter {
    pub at: Position,
    pub end: Position,
    /// The `{` of the lambda the hiding `it` belongs to.
    pub inner: Position,
    /// The `{` of the nearest enclosing lambda whose `it` is hidden.
    pub outer: Position,
}

impl Snapshot {
    /// Whether `lambda`, written without parameters, declares an implicit
    /// `it`: `Some(false)` for a lambda of `run` or `T.() -> R`, `None`
    /// where the function it is passed to is not known.
    fn declares_implicit_parameter(&self, lambda: &Syn, file: &FileView) -> Option<bool> {
        if lambda.first("lambda_parameters").is_some() {
            return Some(false);
        }
        if let Some((_, parameters)) = self.lambda_function(lambda, file) {
            return Some(parameters.len() == 1);
        }
        let path = path_to(&file.tree, lambda.start);
        let index = path.iter().rposition(|node| std::ptr::eq(*node, lambda))?;
        let call = *path.get(index.checked_sub(2)?)?;
        if call.kind != "method_invocation"
            || path.get(index - 1)?.kind != "annotated_lambda"
            || self.invoked(call, file).is_some()
        {
            return None;
        }
        let name = call.child("name")?;
        ONE_PARAMETER.contains(&name.text.as_str()).then_some(true)
    }

    /// The lambda an `it` at `at` belongs to: the nearest enclosing one
    /// that declares `it`, `None` where a lambda around it is not known to.
    fn owner_of_implicit_parameter<'a>(
        &self,
        path: &[&'a Syn],
        file: &FileView,
    ) -> Option<&'a Syn> {
        for lambda in path
            .iter()
            .rev()
            .filter(|node| node.kind == "lambda_literal")
        {
            if self.declares_implicit_parameter(lambda, file)? {
                return Some(lambda);
            }
        }
        None
    }

    /// Each `it` in `file` that hides the used `it` of an enclosing lambda.
    pub fn shadowed_implicit_parameters(&self, file: &FileView) -> Vec<ShadowedImplicitParameter> {
        if !file.text.contains("it") {
            return Vec::new();
        }
        let tree = &file.tree;
        // Every `it` the file reads, with the lambda it belongs to.
        let mut uses: Vec<(&Syn, Vec<&Syn>, Option<&Syn>)> = Vec::new();
        for node in tree.walk() {
            if node.kind != "identifier" || node.text != "it" {
                continue;
            }
            let path = path_to(tree, node.start);
            let named_elsewhere = path.len() >= 2 && {
                let parent = path[path.len() - 2];
                (parent.kind == "field_access"
                    && parent
                        .child("field")
                        .is_some_and(|field| std::ptr::eq(field, node)))
                    || (parent.kind == "method_invocation"
                        && parent
                            .child("name")
                            .is_some_and(|name| std::ptr::eq(name, node)))
                    || parent.kind == "named_argument"
            };
            if named_elsewhere || self.name_in_scope("it", file, node.start).is_some() {
                continue;
            }
            let owner = self.owner_of_implicit_parameter(&path, file);
            uses.push((node, path, owner));
        }
        let used: Vec<Position> = uses
            .iter()
            .filter_map(|(_, _, owner)| owner.map(|lambda| lambda.start))
            .collect();
        let mut found = Vec::new();
        for (node, path, owner) in &uses {
            let Some(owner) = owner else { continue };
            let Some(index) = path.iter().rposition(|n| std::ptr::eq(*n, *owner)) else {
                continue;
            };
            // Outwards from the owner to the type it is written in.
            let hidden = path[..index]
                .iter()
                .rev()
                .take_while(|node| !is_type_declaration(node) && node.kind != "object_literal")
                .filter(|node| node.kind == "lambda_literal")
                .find(|outer| {
                    used.contains(&outer.start)
                        && self.declares_implicit_parameter(outer, file) == Some(true)
                });
            if let Some(outer) = hidden {
                found.push(ShadowedImplicitParameter {
                    at: node.start,
                    end: node.end,
                    inner: owner.start,
                    outer: outer.start,
                });
            }
        }
        found.sort_by_key(|reported| reported.at);
        found
    }
}

#[cfg(test)]
mod tests {
    use crate::indexer::Indexer;
    use crate::language::Language;
    use tower_lsp::lsp_types::Url;

    /// Where the `it` hidden by an enclosing lambda are written, as
    /// (line, column).
    fn shadowed(text: &str) -> Vec<(u32, u32)> {
        let indexer = Indexer::new();
        let uri = Url::parse("file:///demo/Main.kt").unwrap();
        indexer.open(uri.clone(), text.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        snapshot
            .shadowed_implicit_parameters(file)
            .into_iter()
            .map(|found| (found.at.line, found.at.column))
            .collect()
    }

    /// The lines are those the Kotlin LSP answered for this file.
    const PROBE: &str = "package com.demo

fun run(s: String, n: Int) {
    s.let { n.let { it + 1 } }
    s.let { it.length; n.let { it + 1 } }
    s.let { it.length; n.let { x -> x + 1; run { it } } }
    s.let { it.length; n.let { x -> n.let { it + 1 } } }
    s.let { n.let { it + 1 }; it.length }
    s.let { x -> n.let { it + 1 } }
    s.let { it.length; fun f() { n.let { it } } }
    s.let { it.length; n.let { it + it } }
    s.let { it.length; n.let { x -> x }.let { it } }
}
";

    #[test]
    fn an_it_that_hides_the_used_it_of_an_enclosing_lambda_is_reported() {
        assert_eq!(
            shadowed(PROBE),
            vec![
                (4, 31),
                (6, 44),
                (7, 20),
                (9, 41),
                (10, 31),
                (10, 36),
                (11, 46)
            ]
        );
    }

    #[test]
    fn the_nested_filter_of_a_lambda_reports_the_inner_it() {
        let text = "package com.demo

fun run(expected: String): String {
    val a = expected.filterNot { it.isWhitespace() }
    return a.let {
        val b = it.filterNot { it.isWhitespace() }
        b.map { c -> c.toString() }.joinToString { it.uppercase() }
    }
}
";
        assert_eq!(shadowed(text), vec![(5, 31), (6, 51)]);
    }

    #[test]
    fn the_nested_it_inside_an_assert_block_with_a_receiver_is_reported() {
        let text = "package com.demo

class Assertion<T> {
    fun pass(actual: Any? = null) {}
}

class Builder<T>(val subject: T) {
    fun assert(description: String, expected: Any?, assertion: Assertion<T>.(T) -> Unit): Builder<T> = this
}

infix fun <T : CharSequence> Builder<T>.isEqualToIgnoringWhitespace(expected: T): Builder<T> {
    val expectedNormalized = expected.filterNot { it.isWhitespace() }
    return assert(\"equals\", expectedNormalized) {
        val actualNormalized = it.filterNot { it.isWhitespace() }
        pass(actual = actualNormalized)
    }
}
";
        assert_eq!(shadowed(text), vec![(13, 46)]);
    }

    #[test]
    fn a_lambda_of_an_unknown_function_is_not_judged() {
        let text = "package com.demo

fun run(s: String) {
    s.let { it.length; s.unknownCall { it } }
    s.unknownCall { it.length; s.let { it } }
}
";
        assert!(shadowed(text).is_empty());
    }
}
