//! An `if` with an `is` check that gives the checked value or another one
//! can be folded to an elvis: `if (x is T) x else e` is `x as? T ?: e`.
//!
//! The Kotlin LSP warns `If-Then foldable to '?:'` on `if (condition)` and
//! offers the fix that replaces the `if`. The check reports only a plain
//! form: an `if` that gives its value to a variable or to `return`, a
//! parameter of the function as the checked value, a simple type, and the
//! other value on one line. In any other form it reports nothing.

use super::when_exhaustive::{Written, parameter_type};
use crate::feature::Problem;
use crate::feature::semantic::FileView;
use crate::parser::{Position, Syn};
use sha2::{Digest, Sha256};

const FIX_NAME: &str = "Replace 'if' expression with elvis expression";
pub(super) const UPDATE_FILE_TEXT: &str =
    "com.jetbrains.ls.kotlinLsp.requests.core.ModCommandData.UpdateFileText";

pub(super) fn problems(file: &FileView) -> Vec<Problem> {
    let mut reported = Vec::new();
    if file.text.contains(" is ") || file.text.contains(" !is ") {
        visit(file, &file.tree, &mut Vec::new(), &mut reported);
    }
    reported
}

fn visit<'a>(
    file: &FileView,
    node: &'a Syn,
    above: &mut Vec<&'a Syn>,
    reported: &mut Vec<Problem>,
) {
    if node.kind == "if_expression"
        && let Some(problem) = problem(file, node, above)
    {
        reported.push(problem);
    }
    above.push(node);
    for child in &node.children {
        visit(file, child, above, reported);
    }
    above.pop();
}

fn problem(file: &FileView, node: &Syn, above: &[&Syn]) -> Option<Problem> {
    let used = matches!(
        above.last()?.kind.as_str(),
        "return_statement" | "variable_declarator"
    );
    let [keyword, open, condition, close, then, otherwise, other] = node.children.as_slice() else {
        return None;
    };
    if !used
        || keyword.kind != "if"
        || open.kind != "("
        || close.kind != ")"
        || otherwise.kind != "else"
        || condition.kind != "is_expression"
        || has_error(node)
    {
        return None;
    }
    let [value, test, written] = condition.children.as_slice() else {
        return None;
    };
    // A type with type arguments (`Chain<T>`) is a `generic_type`.
    if value.kind != "identifier" || !matches!(written.kind.as_str(), "type_identifier" | "generic_type") {
        return None;
    }
    // The branch that gives the checked value, and the one that gives another.
    let (same, instead) = match test.kind.as_str() {
        "is" => (then, other),
        "!is" => (other, then),
        _ => return None,
    };
    let same = single_expression(same)?;
    let instead = single_expression(instead)?;
    if same.kind != "identifier"
        || same.text != value.text
        || instead.text.contains('\n')
        || instead.text.contains("//")
        || instead.text.contains("/*")
        || !(is_parameter(&value.text, above) || is_val_member(&value.text, above))
    {
        return None;
    }
    let replacement = format!("{} as? {} ?: {}", value.text, written.text, instead.text);
    let data = fix_data(file, keyword.start, node.end, replacement, FIX_NAME);
    Some(Problem {
        at: keyword.start,
        end: close.end,
        code: "IfThenToElvis",
        message: "If-Then foldable to '?:'".to_owned(),
        warning: true,
        unnecessary: false,
        data: Some(data),
    })
}

/// The `data` of an inspection with one fix: replace the text from `start` to
/// `end` with `text`, as the Kotlin LSP sends it.
pub(super) fn fix_data(
    file: &FileView,
    start: Position,
    end: Position,
    text: String,
    name: &str,
) -> serde_json::Value {
    let uri = file.uri.to_string();
    serde_json::json!({
        "diagnosticSource": {"name": "inspection"},
        "fixes": [{
            "modCommandData": {
                "edits": [{
                    "from": offset(&file.text, start),
                    "text": text,
                    "to": offset(&file.text, end),
                }],
                "fileUrl": uri,
                "kind": UPDATE_FILE_TEXT,
            },
            "name": name,
            "stamps": {uri.clone(): stamp(&file.text).to_string()},
        }],
    })
}

/// The expression a branch gives: the branch itself, or the only statement
/// of its block.
fn single_expression(branch: &Syn) -> Option<&Syn> {
    if branch.kind != "block" {
        return Some(branch);
    }
    let [open, statement, close] = branch.children.as_slice() else {
        return None;
    };
    if open.kind != "{" || close.kind != "}" || statement.kind != "expression_statement" {
        return None;
    }
    statement.children.first()
}

/// Whether `name` is a parameter of the function around, declared once.
fn is_parameter(name: &str, above: &[&Syn]) -> bool {
    matches!(parameter_type(name, above), Some(Written::Type(_)))
}

/// Whether `name` is a `val` that the primary constructor of the class around
/// declares, and nothing else in that class declares the same name. A `val`
/// that is not `open` or `override` is stable, as a parameter is, so a check
/// on it can be folded to `as?`. (A `val` in the class body is not judged.)
fn is_val_member(name: &str, above: &[&Syn]) -> bool {
    let Some(class) = above
        .iter()
        .rev()
        .find(|node| node.kind == "class_declaration")
    else {
        return false;
    };
    let declared = class
        .walk()
        .into_iter()
        .filter(|node| {
            matches!(
                node.kind.as_str(),
                "formal_parameter" | "variable_declarator" | "variable_declaration" | "parameter"
            ) && node
                .children
                .iter()
                .any(|part| part.kind == "identifier" && part.text == name)
        })
        .count();
    declared == 1
        && class.first("formal_parameters").is_some_and(|list| {
            list.all("formal_parameter").any(|parameter| {
                parameter
                    .children
                    .iter()
                    .any(|part| part.kind == "identifier" && part.text == name)
                    && parameter.first("val").is_some()
                    && parameter.first("var").is_none()
                    && !parameter.first("modifiers").is_some_and(|modifiers| {
                        modifiers
                            .text
                            .split_whitespace()
                            .any(|word| word == "open" || word == "override")
                    })
            })
        })
}

fn has_error(node: &Syn) -> bool {
    node.kind == "ERROR" || node.children.iter().any(has_error)
}

/// The offset of `at` in `text`, in UTF-16 units as the Kotlin LSP counts.
pub(super) fn offset(text: &str, at: Position) -> usize {
    let mut units = 0;
    for (line, part) in (0..).zip(text.split_inclusive('\n')) {
        if line == at.line {
            let mut column = 0;
            for character in part.chars() {
                if column >= at.column {
                    break;
                }
                column += character.len_utf16() as u32;
                units += character.len_utf16();
            }
            return units;
        }
        units += part.encode_utf16().count();
    }
    units
}

/// The stamp the Kotlin LSP gives a document: the first 8 bytes of the
/// SHA-256 of its length and its UTF-16 units, as a signed number.
pub(super) fn stamp(text: &str) -> i64 {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut hasher = Sha256::new();
    hasher.update((units.len() as i32).to_be_bytes());
    for unit in units {
        hasher.update(unit.to_be_bytes());
    }
    let digest = hasher.finalize();
    i64::from_be_bytes(digest[..8].try_into().expect("a digest has 32 bytes"))
}

#[cfg(test)]
#[path = "if_then_elvis_tests.rs"]
mod tests;
