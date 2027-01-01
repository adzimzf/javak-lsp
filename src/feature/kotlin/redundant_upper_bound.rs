//! A type parameter bound of `Any?` written in `<...>` is redundant, because
//! `Any?` is the implicit upper bound: `<T : Any?>` is `<T>`.
//!
//! The Kotlin LSP warns `Redundant upper bound 'Any?'` on the bound and
//! offers the fix that removes the bound and the `:` before it. It reports
//! only a bound inside a `<...>` type parameter list. A bound in a `where`
//! clause is not judged, and a bound `Any` is not redundant.

use super::if_then_elvis::fix_data;
use crate::feature::Problem;
use crate::feature::semantic::FileView;
use crate::parser::Syn;
use crate::parser::kotlin::raw_tree;

const FIX_NAME: &str = "Remove redundant upper bound 'Any?'";

pub(super) fn problems(file: &FileView) -> Vec<Problem> {
    let mut reported = Vec::new();
    if file.text.contains("Any?")
        && let Some(tree) = raw_tree(&file.text)
    {
        visit(file, &tree, &mut reported);
    }
    reported
}

fn visit(file: &FileView, node: &Syn, reported: &mut Vec<Problem>) {
    if node.kind == "type_parameters" {
        for parameter in node.all("type_parameter") {
            if let Some(problem) = problem(file, parameter) {
                reported.push(problem);
            }
        }
    }
    for child in &node.children {
        visit(file, child, reported);
    }
}

/// The bound of one type parameter, when it is `Any?` or `kotlin.Any?`.
/// The fix removes the text from the end of the name to the end of the bound.
fn problem(file: &FileView, parameter: &Syn) -> Option<Problem> {
    let name = parameter.first("identifier")?;
    let bound = parameter.first("nullable_type")?;
    if !matches!(bound.text.trim(), "Any?" | "kotlin.Any?") {
        return None;
    }
    let data = fix_data(file, name.end, bound.end, String::new(), FIX_NAME);
    Some(Problem {
        at: bound.start,
        end: bound.end,
        code: "RedundantUpperBound",
        message: "Redundant upper bound 'Any?'".to_owned(),
        warning: true,
        unnecessary: true,
        data: Some(data),
    })
}

#[cfg(test)]
#[path = "redundant_upper_bound_tests.rs"]
mod tests;
