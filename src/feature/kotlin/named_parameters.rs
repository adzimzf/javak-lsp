//! Whether an extension can be reached by name where a member of its name is.

use super::completion::{Entry, Item};

/// The parameter names a detail like `(start: Int, end: Int) for String`
/// starts with.
fn detail_parameter_names(detail: &str) -> Option<Vec<String>> {
    let inside = detail.strip_prefix('(')?;
    let mut names = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut previous = ' ';
    for (at, character) in inside.char_indices() {
        let last = match character {
            '<' | '(' | '[' => {
                depth += 1;
                false
            }
            '>' if previous == '-' => false,
            '>' | ']' => {
                depth -= 1;
                false
            }
            ')' => {
                depth -= 1;
                depth < 0
            }
            ',' => depth == 0,
            _ => false,
        };
        previous = character;
        if last {
            let part = &inside[start..at];
            if !part.trim().is_empty() {
                names.push(part.split(':').next().unwrap_or("").trim().to_owned());
            }
            if character == ')' {
                return Some(names);
            }
            start = at + 1;
        }
    }
    None
}

/// Whether every listed member of the extension's name and arity writes
/// other parameter names than the extension.
pub(super) fn named_apart_from_members(entries: &[Entry], extension: &Item, arity: usize) -> bool {
    let Some(written) = detail_parameter_names(&extension.detail) else {
        return false;
    };
    let mut members = entries
        .iter()
        .filter(|entry| entry.item.label == extension.label && !entry.item.detail.contains(" for "))
        .filter_map(|entry| detail_parameter_names(&entry.item.detail))
        .filter(|names| names.len() == arity)
        .peekable();
    members.peek().is_some() && members.all(|names| names != written)
}
