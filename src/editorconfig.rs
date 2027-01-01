//! The indent size `.editorconfig` files set for one file, as the
//! EditorConfig specification (<https://spec.editorconfig.org>) resolves it.

use std::collections::HashMap;
use std::path::Path;

/// The indent size of a file no `.editorconfig` says anything about.
pub(crate) const DEFAULT_INDENT_SIZE: usize = 4;

/// The longest line of a file no `.editorconfig` says anything about.
pub(crate) const DEFAULT_MAX_LINE_LENGTH: usize = 120;

/// An indent no real project passes, so that a typo cannot ask for a huge
/// text.
const MAX_INDENT_SIZE: usize = 32;

/// The indent size of `file`, from the `.editorconfig` files of its
/// directory and the directories above, up to one that says `root = true`.
pub(crate) fn indent_size(file: &Path) -> usize {
    resolve(&properties(file))
}

/// The longest line of `file`: its `max_line_length`, where `off` means no
/// limit. A value that is not a positive number is the default.
pub(crate) fn max_line_length(file: &Path) -> usize {
    match properties(file).get("max_line_length").map(String::as_str) {
        Some("off") => usize::MAX,
        Some(value) => value
            .parse()
            .ok()
            .filter(|columns| *columns > 0)
            .unwrap_or(DEFAULT_MAX_LINE_LENGTH),
        None => DEFAULT_MAX_LINE_LENGTH,
    }
}

/// The properties that the `.editorconfig` files of `file` set for it, with
/// the nearer file and the later section winning.
fn properties(file: &Path) -> HashMap<String, String> {
    let mut configs = Vec::new();
    for directory in file.ancestors().skip(1) {
        let Ok(text) = std::fs::read_to_string(directory.join(".editorconfig")) else {
            continue;
        };
        let root = preamble_says_root(&text);
        configs.push((directory, text));
        if root {
            break;
        }
    }
    let mut properties = HashMap::new();
    for (directory, text) in configs.iter().rev() {
        apply(text, directory, file, &mut properties);
    }
    properties
}

/// `indent_size = tab`, and `indent_style = tab` with no `indent_size`, mean
/// `tab_width`.
fn resolve(properties: &HashMap<String, String>) -> usize {
    let number = |key: &str| {
        let size: usize = properties.get(key)?.parse().ok()?;
        (size > 0).then(|| size.min(MAX_INDENT_SIZE))
    };
    let is = |key: &str, value: &str| properties.get(key).is_some_and(|set| set == value);
    let tabs = is("indent_size", "tab")
        || !properties.contains_key("indent_size") && is("indent_style", "tab");
    number(if tabs { "tab_width" } else { "indent_size" }).unwrap_or(DEFAULT_INDENT_SIZE)
}

/// The `key = value` of a line, both in lower case.
fn pair(line: &str) -> Option<(String, String)> {
    let (key, value) = line.split_once('=')?;
    Some((
        key.trim().to_ascii_lowercase(),
        value.trim().to_ascii_lowercase(),
    ))
}

fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with(['#', ';']))
}

fn section(line: &str) -> Option<&str> {
    line.strip_prefix('[')?.strip_suffix(']')
}

fn preamble_says_root(text: &str) -> bool {
    lines(text)
        .take_while(|line| section(line).is_none())
        .filter_map(pair)
        .any(|(key, value)| key == "root" && value == "true")
}

/// Sets in `properties` what the sections of `text` that name `file` say.
fn apply(text: &str, directory: &Path, file: &Path, properties: &mut HashMap<String, String>) {
    let Ok(relative) = file.strip_prefix(directory) else {
        return;
    };
    let relative: Vec<char> = relative
        .to_string_lossy()
        .replace('\\', "/")
        .chars()
        .collect();
    let name_at = relative
        .iter()
        .rposition(|c| *c == '/')
        .map_or(0, |at| at + 1);
    let mut matching = false;
    for line in lines(text) {
        if let Some(glob) = section(line) {
            // A glob with no `/` names a file in any directory.
            let subject = if glob.contains('/') {
                &relative[..]
            } else {
                &relative[name_at..]
            };
            let glob: Vec<char> = glob.strip_prefix('/').unwrap_or(glob).chars().collect();
            matching = matches(&glob, subject);
        } else if matching && let Some((key, value)) = pair(line) {
            if value == "unset" {
                properties.remove(&key);
            } else {
                properties.insert(key, value);
            }
        }
    }
}

/// Whether the section glob `glob` matches all of `text`.
fn matches(glob: &[char], text: &[char]) -> bool {
    let Some((&first, rest)) = glob.split_first() else {
        return text.is_empty();
    };
    let one = |fits: bool, rest: &[char]| fits && matches(rest, &text[1..]);
    let literal = |wanted: char, rest: &[char]| one(text.first() == Some(&wanted), rest);
    match first {
        '*' if rest.first() == Some(&'*') => {
            let rest = &rest[1..];
            // `**/` also stands for no directory at all.
            rest.first() == Some(&'/') && matches(&rest[1..], text)
                || (0..=text.len()).any(|at| matches(rest, &text[at..]))
        }
        '*' => (0..=text.len())
            .take_while(|&at| at == 0 || text[at - 1] != '/')
            .any(|at| matches(rest, &text[at..])),
        '?' => one(text.first().is_some_and(|c| *c != '/'), rest),
        '\\' if !rest.is_empty() => literal(rest[0], &rest[1..]),
        '[' => match rest.iter().position(|c| *c == ']') {
            Some(end) => {
                let (set, rest) = (&rest[..end], &rest[end + 1..]);
                one(text.first().is_some_and(|c| in_set(set, *c)), rest)
            }
            None => literal(first, rest),
        },
        '{' => match alternatives(rest) {
            Some((choices, rest)) if choices.len() > 1 => choices
                .iter()
                .any(|choice| matches(&[choice, rest].concat(), text)),
            Some((choices, rest)) => match choices.first().and_then(|one| range(one)) {
                Some(numbers) => (1..=text.len()).any(|at| {
                    let number: String = text[..at].iter().collect();
                    number.parse().is_ok_and(|n| numbers.contains(&n)) && matches(rest, &text[at..])
                }),
                // A brace with one plain word is itself.
                None => literal(first, &glob[1..]),
            },
            None => literal(first, rest),
        },
        _ => literal(first, rest),
    }
}

/// `c` in a `[seq]` or `[!seq]` with ranges.
fn in_set(set: &[char], c: char) -> bool {
    let (negated, set) = match set.split_first() {
        Some(('!', rest)) => (true, rest),
        _ => (false, set),
    };
    let mut found = false;
    let mut at = 0;
    while at < set.len() {
        if at + 2 < set.len() && set[at + 1] == '-' {
            found |= (set[at]..=set[at + 2]).contains(&c);
            at += 3;
        } else {
            found |= set[at] == c;
            at += 1;
        }
    }
    c != '/' && found != negated
}

/// The comma-separated choices up to the `}` that closes a `{`, and what
/// follows it; `None` where nothing closes it.
fn alternatives(glob: &[char]) -> Option<(Vec<&[char]>, &[char])> {
    let mut choices = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (at, c) in glob.iter().enumerate() {
        match c {
            '{' => depth += 1,
            '}' if depth == 0 => {
                choices.push(&glob[start..at]);
                return Some((choices, &glob[at + 1..]));
            }
            '}' => depth -= 1,
            ',' if depth == 0 => {
                choices.push(&glob[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    None
}

/// The numbers of a `{num1..num2}`.
fn range(choice: &[char]) -> Option<std::ops::RangeInclusive<i64>> {
    let text: String = choice.iter().collect();
    let (low, high) = text.split_once("..")?;
    Some(low.parse().ok()?..=high.parse().ok()?)
}

#[cfg(test)]
mod tests;
