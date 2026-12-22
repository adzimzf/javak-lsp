//! The inspection `ReplaceIsEmptyWithIfEmpty`: `if (name.isEmpty()) other
//! else name` of a `String` is `name.ifEmpty { other }`. It is a warning on
//! the `if`, and carries the Kotlin LSP's fix as `data`: the text to put in
//! place of the whole `if`, and the stamp of the file it was made for.
//!
//! Only a plain name tested and returned, a branch that is one expression
//! and a file of ASCII (so that a column is an offset) are judged.

use crate::feature::Problem;
use crate::feature::semantic::{FileView, Snapshot};
use crate::parser::Position;
use serde_json::json;
use sha2::{Digest, Sha256};

const TITLE: &str = "Replace with 'ifEmpty {...}'";

pub(super) fn problems(snapshot: &Snapshot, file: &FileView) -> Vec<Problem> {
    let mut reported = Vec::new();
    if !file.text.contains("isEmpty") || !file.text.is_ascii() {
        return reported;
    }
    for node in file.tree.walk() {
        if node.kind != "if_expression" {
            continue;
        }
        // `if`, `(`, condition, `)`, then, `else`, else: nothing else.
        let [keyword, _, condition, _, then, otherwise, last] = node.children.as_slice() else {
            continue;
        };
        if keyword.kind != "if" || otherwise.kind != "else" || then.kind == "block" {
            continue;
        }
        let (Some(object), Some(name)) = (condition.child("object"), condition.child("name"))
        else {
            continue;
        };
        if condition.kind != "method_invocation"
            || name.text != "isEmpty"
            || object.kind != "identifier"
            || last.kind != "identifier"
            || last.text != object.text
            || then.start.line != then.end.line
            || condition
                .child("arguments")
                .is_some_and(|arguments| arguments.children.len() > 2)
            || snapshot
                .type_of_expression(object, file)
                .is_none_or(|found| found.name != "String" || found.nullable)
        {
            continue;
        }
        let (Some(from), Some(to)) = (
            offset(&file.text, node.start),
            offset(&file.text, node.end),
        ) else {
            continue;
        };
        let default = then_text(&file.text, then.start, then.end);
        let uri = file.uri.to_string();
        reported.push(Problem {
            at: keyword.start,
            end: keyword.end,
            code: "ReplaceIsEmptyWithIfEmpty",
            message: TITLE.to_owned(),
            warning: true,
            data: Some(json!({
                "diagnosticSource": {"name": "inspection"},
                "fixes": [{
                    "modCommandData": {
                        "edits": [{
                            "from": from,
                            "text": format!("{}.ifEmpty {{ {default} }}", object.text),
                            "to": to,
                        }],
                        "fileUrl": uri,
                        "kind": "com.jetbrains.ls.kotlinLsp.requests.core.ModCommandData.UpdateFileText",
                    },
                    "name": TITLE,
                    "stamps": {uri.clone(): stamp(&file.text).to_string()},
                }],
            })),
        });
    }
    reported
}

/// The characters of a line before `at`, plus those of the lines above.
fn offset(text: &str, at: Position) -> Option<usize> {
    let mut before = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index == at.line as usize {
            return (at.column as usize <= line.len()).then(|| before + at.column as usize);
        }
        before += line.len();
    }
    (at.line as usize == text.split_inclusive('\n').count() && at.column == 0).then_some(before)
}

fn then_text(text: &str, start: Position, end: Position) -> String {
    text.lines()
        .nth(start.line as usize)
        .map(|line| line[start.column as usize..end.column as usize].to_owned())
        .unwrap_or_default()
}

/// What the Kotlin LSP calls the stamp of a document: the first eight bytes
/// of the SHA-256 of its length and its UTF-16 characters, big endian.
fn stamp(text: &str) -> i64 {
    let units: Vec<u16> = text.encode_utf16().collect();
    let mut digest = Sha256::new();
    digest.update((units.len() as i32).to_be_bytes());
    for unit in &units {
        digest.update(unit.to_be_bytes());
    }
    let bytes = digest.finalize();
    i64::from_be_bytes(bytes[..8].try_into().expect("eight bytes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_stamp_is_the_first_eight_bytes_of_the_sha256_of_the_length_and_the_characters() {
        // The SHA-256 of four zero bytes, as `DocumentStamp.of` reads it.
        assert_eq!(stamp(""), -2_360_060_374_177_730_597);
    }
}
