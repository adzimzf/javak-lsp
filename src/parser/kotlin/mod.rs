//! Kotlin, read with tree-sitter-kotlin-ng. The semantic layer reads the
//! Kotlin tree lowered to the Java shape ([`lower`]); the outline and the
//! declared names are read off the Kotlin tree itself ([`outline`]).

mod errors;
mod lower;
mod outline;
mod recovery;

use super::treesitter::{FoldKinds, Grammar, empty_tree};
use super::{Finding, Fold, Name, Outline, Position, Syn, Syntax};

pub struct Kotlin;

pub static GRAMMAR: Grammar = Grammar {
    language: || tree_sitter_kotlin_ng::LANGUAGE.into(),
    names: &["identifier"],
    package_or_import: &["package_header", "import"],
    folds: FoldKinds {
        members: &[
            "function_declaration",
            "secondary_constructor",
            "anonymous_initializer",
        ],
        body_wrappers: &["function_body"],
        blocks: &["class_body", "enum_class_body", "block", "lambda_literal"],
        switch_blocks: &[],
        switch_arms: &[],
        block_comments: &["block_comment", "multiline_comment"],
    },
};

/// The file as the grammar parses it, not lowered to the Java shape: a
/// nullable type keeps its `?`, a modifier its kind, a comment its place.
///
/// A bodiless `actual annotation class` has its annotation lines and its
/// `annotation` word blanked ([`bodiless_class_lines`]); hover reads them
/// from the text.
///
/// An annotation of the primary constructor written on a line of its own is
/// kept: it moves up onto the class's header line ([`constructor_lines`]).
pub fn raw_tree(text: &str) -> Option<Syn> {
    GRAMMAR.snapshot(&readable(text, true))
}

/// The file as the grammar parses it, with the rewrites of [`readable`] but
/// not lowered, for the outline a Kotlin file's document symbols list.
pub fn placed_tree(text: &str) -> Option<Syn> {
    recovery::recovered(&readable(text, false), |text| GRAMMAR.snapshot(text))
}

impl Syntax for Kotlin {
    fn lists_members_in_workspace_symbols(&self) -> bool {
        true
    }

    fn syntax_errors(&self, text: &str) -> Vec<Finding> {
        let findings = GRAMMAR.syntax_errors(&catch_lines(text));
        // Where the parser could place nothing, the compiler's parser still
        // says which call is left open.
        if findings
            .iter()
            .any(|finding| finding.message.starts_with("unexpected"))
        {
            let open = errors::open_calls(text);
            if !open.is_empty() {
                return open;
            }
        }
        // A call left open before a `->` is missing an argument, whatever the
        // grammar makes of what follows.
        if findings
            .iter()
            .any(|finding| finding.message.starts_with("missing"))
        {
            let open = errors::open_calls(text);
            if open
                .iter()
                .any(|finding| finding.message == "Expecting an argument")
            {
                return open;
            }
        }
        findings
    }

    fn package(&self, text: &str) -> Option<String> {
        outline::package(&GRAMMAR.snapshot(&catch_lines(text))?)
    }

    fn outline(&self, text: &str) -> Vec<Outline> {
        let Some(tree) = GRAMMAR.snapshot(&catch_lines(text)) else {
            return Vec::new();
        };
        let mut entries = outline::outline(&tree);
        entries.sort_by_key(|entry| entry.selection);
        entries
    }

    fn tree(&self, text: &str) -> Syn {
        let text = readable(text, false);
        if text.len() >= LARGE_FILE
            && let Some(tree) = chunked_tree(&text)
        {
            return tree;
        }
        GRAMMAR
            .snapshot(&text)
            .map_or_else(empty_tree, |tree| lower::lower(&tree))
    }

    fn name_at(&self, text: &str, cursor: Position) -> Option<Name> {
        GRAMMAR.name_at(&catch_lines(text), cursor)
    }

    fn declared_names(&self, text: &str) -> Vec<String> {
        GRAMMAR
            .snapshot(&catch_lines(text))
            .map(|tree| outline::declared_names(&tree))
            .unwrap_or_default()
    }

    fn folds(&self, text: &str) -> Vec<Fold> {
        GRAMMAR.folds(&catch_lines(text))
    }
}

/// The text as the grammar reads it: [`catch_lines`], [`constructor_lines`]
/// and [`bodiless_class_lines`].
fn readable(text: &str, keep_annotation: bool) -> std::borrow::Cow<'_, str> {
    let text = match catch_lines(text) {
        std::borrow::Cow::Borrowed(text) => constructor_lines(text, keep_annotation),
        std::borrow::Cow::Owned(text) => {
            std::borrow::Cow::Owned(constructor_lines(&text, keep_annotation).into_owned())
        }
    };
    match bodiless_class_lines(&text) {
        std::borrow::Cow::Borrowed(_) => text,
        std::borrow::Cow::Owned(read) => std::borrow::Cow::Owned(read),
    }
}

/// The text as the grammar reads it before the other rewrites:
/// [`catch_trailing_commas`], then [`catch_rewrites`].
fn catch_lines(text: &str) -> std::borrow::Cow<'_, str> {
    match catch_trailing_commas(text) {
        std::borrow::Cow::Borrowed(text) => catch_rewrites(text),
        std::borrow::Cow::Owned(text) => std::borrow::Cow::Owned(catch_rewrites(&text).into_owned()),
    }
}

/// The text with the optional trailing comma of a `catch` parameter list
/// blanked (`catch (e: Exception,)` becomes `catch (e: Exception )`). The
/// grammar allows one `,` before the `)`, possibly on its own line, and
/// reads it as an error that takes the rest of the file with it. A space
/// keeps every byte in its line and column. Only the comma that is the last
/// token before the closing `)` is blanked: `e: Exception,,` stays invalid.
fn catch_trailing_commas(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("catch") {
        return std::borrow::Cow::Borrowed(text);
    }
    let bytes = text.as_bytes();
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut commas: Vec<usize> = Vec::new();
    for (start, _) in text.match_indices("catch") {
        let end = start + "catch".len();
        if (start > 0 && is_word(bytes[start - 1])) || bytes.get(end).is_some_and(|&b| is_word(b)) {
            continue;
        }
        let Some(open) = (end..bytes.len()).find(|&i| !bytes[i].is_ascii_whitespace()) else {
            continue;
        };
        if bytes[open] != b'(' {
            continue;
        }
        let mut depth = 0usize;
        let mut close = None;
        for (i, &b) in bytes.iter().enumerate().skip(open) {
            match b {
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        close = Some(i);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(close) = close else {
            continue;
        };
        let last = (open + 1..close).rev().find(|&i| !bytes[i].is_ascii_whitespace());
        if let Some(last) = last
            && bytes[last] == b','
        {
            commas.push(last);
        }
    }
    if commas.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut written = bytes.to_vec();
    for comma in commas {
        written[comma] = b' ';
    }
    std::borrow::Cow::Owned(String::from_utf8(written).unwrap_or_else(|_| text.to_owned()))
}

/// The text with the grammar's rewrites of `when` guards, square
/// destructuring and `catch` blocks, in that order.
fn catch_rewrites(text: &str) -> std::borrow::Cow<'_, str> {
    match when_guards(text) {
        std::borrow::Cow::Borrowed(text) => match square_destructuring(text) {
            std::borrow::Cow::Borrowed(text) => catch_blocks(text),
            std::borrow::Cow::Owned(text) => {
                std::borrow::Cow::Owned(catch_blocks(&text).into_owned())
            }
        },
        std::borrow::Cow::Owned(text) => std::borrow::Cow::Owned(
            match square_destructuring(&text) {
                std::borrow::Cow::Borrowed(text) => catch_blocks(text).into_owned(),
                std::borrow::Cow::Owned(text) => catch_blocks(&text).into_owned(),
            },
        ),
    }
}

/// The text with each `when` entry guard (`is T if cond -> ..`) read as a
/// condition list. tree-sitter-kotlin-ng does not accept an `if` after the
/// type test or the value of a `when` entry; it reads the rest of the file as
/// an error and loses every declaration below. The guard's `if` becomes `, `
/// (`is T if c ->` becomes `is T ,  c ->`). An `else if` before the guard's
/// `->` is blanked, `else` and `if` both. Every byte keeps its line and column.
///
/// A word `if` starts a guard when the text before it ends in a letter, a
/// digit, `_`, `)`, `]`, `>`, `?`, `"`, `'` or a backtick (not `->`), and
/// scanning forward reaches a `->` at bracket depth 0 first. The scan stops
/// at a `;`, an unmatched closing bracket, or a line break that is not inside
/// `(` or `[` and does not continue over `&&`, `||` or a `->`. An arrow after
/// `as (..)` or `as? (..)` is a type, not the guard's arrow. Only the `if`
/// words that start a real token (not inside a string or a comment) count.
fn when_guards(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("when") || !text.contains("if") {
        return std::borrow::Cow::Borrowed(text);
    }
    let bytes = text.as_bytes();
    let mut guards: Vec<usize> = Vec::new();
    for (start, _) in text.match_indices("if") {
        let before_word = start > 0 && is_word_byte(bytes[start - 1]);
        let after_word = bytes.get(start + 2).is_some_and(|byte| is_word_byte(*byte));
        if before_word || after_word {
            continue;
        }
        let head = text[..start].trim_end_matches([' ', '\t', '\r', '\n']);
        let Some(last) = head.bytes().last() else {
            continue;
        };
        let may_precede = last.is_ascii_alphanumeric()
            || last >= 0x80
            || matches!(last, b'_' | b')' | b']' | b'>' | b'?' | b'"' | b'\'' | b'`');
        if !may_precede || head.ends_with("->") {
            continue;
        }
        if guard_arrow_follows(text, start) {
            guards.push(start);
        }
    }
    if guards.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let Some(tokens) = errors::tokens(text) else {
        return when_rewrite(text, &guards);
    };
    let guards: Vec<usize> = guards
        .into_iter()
        .filter(|start| {
            tokens
                .binary_search_by_key(start, |token| token.start)
                .is_ok()
        })
        .collect();
    when_rewrite(text, &guards)
}

/// Every byte of a word: an ASCII letter, digit or `_`, or part of a
/// non-ASCII character.
fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80
}

/// The text with the `if` of each guard at `guards` rewritten (see
/// [`when_guards`]). Borrowed when there are none.
fn when_rewrite<'a>(text: &'a str, guards: &[usize]) -> std::borrow::Cow<'a, str> {
    if guards.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut written = text.as_bytes().to_vec();
    for &start in guards {
        let head = text[..start].trim_end_matches([' ', '\t', '\r', '\n']);
        let else_start = head.strip_suffix("else").filter(|rest| {
            !rest.bytes().last().is_some_and(is_word_byte)
        });
        if let Some(rest) = else_start {
            let else_at = rest.len();
            written[else_at..else_at + 4].fill(b' ');
            written[start..start + 2].fill(b' ');
        } else {
            written[start] = b',';
            written[start + 1] = b' ';
        }
    }
    std::borrow::Cow::Owned(String::from_utf8(written).unwrap_or_else(|_| text.to_owned()))
}

/// Whether a `->` at bracket depth 0 follows the `if` at `start` before the
/// line or the statement ends (see [`when_guards`]).
fn guard_arrow_follows(text: &str, start: usize) -> bool {
    let bytes = text.as_bytes();
    let mut stack: Vec<u8> = Vec::new();
    let mut index = start + 2;
    while index < bytes.len() {
        let byte = bytes[index];
        match byte {
            b'"' => match errors::skip_string(bytes, index) {
                Some(end) => index = end,
                None => return false,
            },
            b'\'' => {
                let mut end = index + 1;
                while end < bytes.len() && bytes[end] != b'\'' && bytes[end] != b'\n' {
                    end += if bytes[end] == b'\\' { 2 } else { 1 };
                }
                if bytes.get(end) != Some(&b'\'') {
                    return false;
                }
                index = end + 1;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
            }
            b'/' if bytes.get(index + 1) == Some(&b'*') => {
                let mut depth = 0;
                while index < bytes.len() {
                    if bytes[index..].starts_with(b"/*") {
                        depth += 1;
                        index += 2;
                    } else if bytes[index..].starts_with(b"*/") {
                        depth -= 1;
                        index += 2;
                        if depth == 0 {
                            break;
                        }
                    } else {
                        index += 1;
                    }
                }
            }
            b'(' | b'[' | b'{' => {
                stack.push(byte);
                index += 1;
            }
            b')' | b']' | b'}' => {
                let open = match byte {
                    b')' => b'(',
                    b']' => b'[',
                    _ => b'{',
                };
                if stack.pop() != Some(open) {
                    return false;
                }
                index += 1;
            }
            b';' => return false,
            b'\n' => {
                let inside_parentheses = matches!(stack.last(), Some(b'(' | b'['));
                if !inside_parentheses && !continues_line(text, index) {
                    return false;
                }
                index += 1;
            }
            b'-' if bytes.get(index + 1) == Some(&b'>') => {
                if stack.is_empty() && !follows_as_type(text, index) {
                    return true;
                }
                index += 2;
            }
            _ => index += 1,
        }
    }
    false
}

/// Whether a line break at `newline` does not end the expression: the line
/// before ends with `&&`, `||`, `if` or `else` (a guard's `if` or an `else`
/// before its `if` on the next line), or the text after starts with `&&`,
/// `||` or `->`.
fn continues_line(text: &str, newline: usize) -> bool {
    let before = text[..newline].trim_end_matches([' ', '\t', '\r']);
    let after = text[newline..].trim_start_matches([' ', '\t', '\r', '\n']);
    let keyword = |word: &str| {
        before.strip_suffix(word).is_some_and(|rest| {
            !rest.bytes().last().is_some_and(is_word_byte)
        })
    };
    before.ends_with("&&")
        || before.ends_with("||")
        || keyword("if")
        || keyword("else")
        || after.starts_with("&&")
        || after.starts_with("||")
        || after.starts_with("->")
}

/// Whether the `->` at `arrow` ends a type after `as (..)` or `as? (..)`.
fn follows_as_type(text: &str, arrow: usize) -> bool {
    let head = text[..arrow].trim_end_matches([' ', '\t', '\r', '\n']);
    if !head.ends_with(')') {
        return false;
    }
    let mut depth = 0;
    let mut open = None;
    for (index, byte) in head.bytes().enumerate().rev() {
        match byte {
            b')' => depth += 1,
            b'(' => {
                depth -= 1;
                if depth == 0 {
                    open = Some(index);
                    break;
                }
            }
            _ => {}
        }
    }
    let Some(open) = open else {
        return false;
    };
    let before = head[..open].trim_end_matches([' ', '\t']);
    let keyword = before
        .strip_suffix("as?")
        .or_else(|| before.strip_suffix("as"));
    keyword.is_some_and(|rest| !rest.bytes().last().is_some_and(is_word_byte))
}

/// The text with a destructuring written in square brackets (`for ([a, b]
/// in pairs)`, `val [a, b] = pair`, `{ [a, b] -> .. }`, Kotlin 2.4) written in parentheses. The
/// grammar does not know the brackets: it reads the rest of the file as a
/// string and loses every declaration below. Each bracket becomes one
/// parenthesis, so every token stays in its line and column.
fn square_destructuring(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('[') {
        return std::borrow::Cow::Borrowed(text);
    }
    let bytes = text.as_bytes();
    let word_before = |end: usize, word: &str| {
        let head = text[..end].trim_end_matches([' ', '\t']);
        head.ends_with(word)
            && !head[..head.len() - word.len()]
                .ends_with(|c: char| c.is_alphanumeric() || c == '_')
    };
    let mut swaps: Vec<(usize, usize)> = Vec::new();
    for (open, byte) in bytes.iter().enumerate() {
        if *byte != b'[' {
            continue;
        }
        let declaration = word_before(open, "val")
            || word_before(open, "var")
            || text[..open]
                .trim_end_matches([' ', '\t'])
                .strip_suffix('(')
                .is_some_and(|before| word_before(before.len(), "for"));
        // A lambda's parameter (`{ [a, b] -> .. }`, `act@{ [a, _] -> .. }`):
        // a `{` or `,` before the bracket, and `->` after it.
        let lambda_parameter = text[..open]
            .trim_end_matches([' ', '\t', '\n', '\r'])
            .ends_with(['{', ',']);
        if !declaration && !lambda_parameter {
            continue;
        }
        let Some(length) = text[open + 1..].find(|c: char| {
            !(c.is_alphanumeric() || matches!(c, '_' | ',' | ' ' | '\t' | ':' | '<' | '>' | '?' | '.'))
        }) else {
            continue;
        };
        let close = open + 1 + length;
        let arrow = text[close + 1..].trim_start_matches([' ', '\t']).starts_with("->")
            || text[close + 1..].trim_start_matches([' ', '\t']).starts_with(',')
                && text[..open].trim_end_matches([' ', '\t', '\n', '\r']).ends_with('{');
        if bytes[close] == b']' && (declaration || arrow) {
            swaps.push((open, close));
        }
    }
    if swaps.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut written = text.as_bytes().to_vec();
    for (open, close) in swaps {
        written[open] = b'(';
        written[close] = b')';
    }
    std::borrow::Cow::Owned(String::from_utf8(written).unwrap_or_else(|_| text.to_owned()))
}

/// The text with a `catch` that starts a line, below the `}` that closes
/// the block before it, joined to that brace by a block comment. The grammar
/// reads `}` newline `catch` after a `catch` block as an error that takes the
/// rest of the file with it (no class body, no members, no definition),
/// where `} catch` on one line, and a `catch` on its own line after the `try`
/// block, are fine. The comment runs from the end of the brace's line over
/// the indentation of the `catch` line, so every token stays on its line and
/// in its column.
fn catch_blocks(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("catch") {
        return std::borrow::Cow::Borrowed(text);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut opens: Vec<usize> = Vec::new();
    let mut closes: Vec<usize> = Vec::new();
    let mut previous: Option<usize> = None;
    for (index, line) in lines.iter().enumerate() {
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let indent = line.len() - trimmed.len();
        let keyword = trimmed.strip_prefix("catch").is_some_and(|rest| {
            rest.starts_with(|c: char| c.is_whitespace()) || rest.starts_with('(')
        });
        if keyword
            && indent >= 2
            && let Some(brace) = previous
            && lines[brace].trim_end().ends_with('}')
            && !lines[brace].contains("//")
        {
            opens.push(brace);
            closes.push(index);
        }
        previous = Some(index);
    }
    if opens.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let hidden: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            if opens.contains(&index) {
                let end = line.trim_end().len();
                format!("{}/*{}", &line[..end], &line[end..])
            } else if closes.contains(&index) {
                format!("*/{}", &line[2..])
            } else {
                (*line).to_owned()
            }
        })
        .collect();
    std::borrow::Cow::Owned(hidden.join("\n"))
}

/// The text with the annotations above a top-level `actual annotation class`
/// without a body blanked out, and a `;` ended its header (`@Target(FIELD)` /
/// `@MustBeDocumented` / `public actual annotation class Volatile`, as the
/// standard library writes them): the grammar reads such a header together
/// with what follows as one call and leaves no class in the tree. The
/// annotations of a library's platform class tell no definition anything.
/// Every position stays where it is.
fn bodiless_class_lines(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("class ") && !text.contains("interface ") {
        return std::borrow::Cow::Borrowed(text);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut ended: Vec<usize> = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let keyword = words
            .iter()
            .position(|word| matches!(*word, "class" | "interface"));
        let plain = keyword.is_some_and(|at| {
            words[..at].iter().all(|word| {
                matches!(
                    *word,
                    "public"
                        | "internal"
                        | "private"
                        | "protected"
                        | "actual"
                        | "expect"
                        | "annotation"
                        | "open"
                        | "abstract"
                        | "sealed"
                )
            }) && words.len() == at + 2
                && words[at + 1]
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_')
        });
        if !plain
            || !words.contains(&"actual")
            || !words.contains(&"annotation")
            || line.starts_with(char::is_whitespace)
            || !lines[index - 1].starts_with('@')
        {
            continue;
        }
        // Another declaration follows: the next line of text is a comment,
        // an annotation or a declaration at the margin.
        let next = lines[index + 1..]
            .iter()
            .find(|next| !next.trim().is_empty());
        if next.is_none_or(|next| {
            !next.starts_with(char::is_whitespace) && !next.starts_with(['{', ':', ')'])
        }) {
            ended.push(index);
        }
    }
    if ended.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let blanked: Vec<usize> = ended
        .iter()
        .flat_map(|end| {
            let first = (0..*end)
                .rev()
                .take_while(|above| lines[*above].starts_with('@'))
                .last()
                .unwrap_or(*end);
            first..*end
        })
        .collect();
    let lines: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            if blanked.contains(&index) {
                " ".repeat(line.len())
            } else if ended.contains(&index) {
                format!(
                    "{};",
                    line.trim_end().replacen("annotation", "          ", 1)
                )
            } else {
                (*line).to_owned()
            }
        })
        .collect();
    std::borrow::Cow::Owned(lines.join("\n"))
}

/// Annotations a library keeps in its sources only: they are not in the
/// class files the Kotlin LSP reads a library through.
pub const SOURCE_RETENTION: &[&str] = &["Suppress", "OptIn", "ExperimentalStdlibApi"];

/// The annotations (`@Name`, no arguments) above the `actual annotation
/// class` header on `line`, when [`bodiless_class_lines`] blanked them out of
/// the tree. Annotations of source retention are left out.
pub fn bodiless_annotations(text: &str, line: u32) -> Option<Vec<String>> {
    let lines: Vec<&str> = text.split('\n').collect();
    let at = line as usize;
    let words: Vec<&str> = lines.get(at)?.split_whitespace().collect();
    if !words.contains(&"actual") || !words.contains(&"annotation") {
        return None;
    }
    let mut written: Vec<String> = lines[..at]
        .iter()
        .rev()
        .take_while(|above| above.starts_with('@'))
        .filter_map(|above| {
            let name: String = above[1..]
                .chars()
                .take_while(|c| c.is_alphanumeric() || matches!(*c, '_' | '.'))
                .collect();
            let name = name.rsplit('.').next()?.to_owned();
            (!name.is_empty() && !SOURCE_RETENTION.contains(&name.as_str()))
                .then(|| format!("@{name}"))
        })
        .collect();
    written.reverse();
    Some(written)
}

/// The text with an annotation of a primary constructor written on a line of
/// its own (`class Regex` / `@PublishedApi` / `internal constructor(…)`)
/// blanked out: the grammar reads nothing of the class after it, no body
/// and no members. The blanks keep every other position where it is, and an
/// annotation of a constructor tells no definition anything.
///
/// With `keep_annotation` the annotation and the constructor go up onto the
/// header line instead (`class Regex @PublishedApi internal constructor(…)`),
/// where the grammar reads them with the body that follows: what hover
/// writes of the class needs them.
fn constructor_lines(text: &str, keep_annotation: bool) -> std::borrow::Cow<'_, str> {
    if !text.contains("constructor") {
        return std::borrow::Cow::Borrowed(text);
    }
    let lines: Vec<&str> = text.split('\n').collect();
    let mut blank = Vec::new();
    let mut joined: Vec<(usize, String)> = Vec::new();
    for (index, line) in lines.iter().enumerate().skip(1) {
        let words: Vec<&str> = line.split_whitespace().collect();
        let constructor = words
            .iter()
            .position(|word| word.starts_with("constructor"))
            .is_some_and(|at| {
                words[..at].iter().all(|word| {
                    matches!(
                        *word,
                        "internal" | "private" | "protected" | "public" | "actual" | "expect"
                    )
                })
            });
        let above = lines[index - 1].trim();
        let annotation = above.starts_with('@')
            && above.len() > 1
            && above[1..].chars().next().is_some_and(char::is_alphabetic)
            && above.split_whitespace().count() == 1
            && above.matches('(').count() == above.matches(')').count();
        // The line above the annotation is the class's header, not a body
        // member: it is not a line of a body when it opens none.
        let header_above = index >= 2
            && ["class ", "object ", "interface "].iter().any(|keyword| {
                let written = lines[index - 2].trim_start();
                written.contains(keyword) && !written.contains('{') && !written.contains('(')
            });
        if constructor && annotation && header_above {
            if keep_annotation {
                joined.push((index - 2, format!("{above} {}", line.trim())));
                blank.push(index);
            }
            blank.push(index - 1);
        }
        // The same for the comment of the constructor, written between the
        // class's header and the constructor (`public expect class ByteArray`
        // / `/** … */` / `public constructor(size: Int) {`).
        if constructor
            && above.ends_with("*/")
            && let Some(start) = (0..index)
                .rev()
                .find(|above| lines[*above].trim_start().starts_with("/*"))
            && start >= 1
            && ["class ", "object ", "interface "].iter().any(|keyword| {
                let written = lines[start - 1].trim_start();
                written.contains(keyword) && !written.contains('{') && !written.contains('(')
            })
        {
            // The constructor goes up onto the header, where the grammar
            // reads it with the body that follows.
            if let Some(at) = line.find("constructor") {
                joined.push((start - 1, line[at..].to_owned()));
                blank.extend(start..=index);
            }
        }
    }
    if blank.is_empty() {
        return std::borrow::Cow::Borrowed(text);
    }
    let hidden: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            if blank.contains(&index) {
                " ".repeat(line.len())
            } else if let Some((_, rest)) = joined.iter().find(|(header, _)| *header == index) {
                format!("{} {rest}", line.trim_end())
            } else {
                (*line).to_owned()
            }
        })
        .collect();
    std::borrow::Cow::Owned(hidden.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `IncrementalJvmCache.kt` of `kotlin-compiler-embeddable` 2.4.21: a
    /// `for ([facade, parts] in map)` in the middle of the file.
    const SQUARE: &str = "class Cache {\n    fun clear() {\n        for ([facade, parts] in map.entries) {\n            use(facade)\n        }\n        val [a, b] = pair\n    }\n}\n\n@TestOnly\nfun <T : Comparable<T>> Collection<T>.dumpCollection(): String =\n    \"[${sorted()}]\"\n";

    #[test]
    fn a_destructuring_in_square_brackets_does_not_hide_the_declarations_below() {
        let tree = Kotlin.tree(SQUARE);
        let mut names = Vec::new();
        for child in &tree.children {
            if child.kind == "method_declaration" {
                names.push(child.child("name").map(|name| name.text.clone()));
            }
        }
        assert!(names.contains(&Some("dumpCollection".to_owned())), "{names:?}");
        assert!(Kotlin.syntax_errors(SQUARE).is_empty());
        assert_eq!(square_destructuring(SQUARE).len(), SQUARE.len());
        assert!(matches!(
            square_destructuring("val x = a[0]\nfor (i in list[1]) {}\n"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    /// `SupertypeUtils.kt` of `kotlin-compiler-embeddable` 2.4.21: lambda
    /// parameters in square brackets, in a call and after a label.
    const SQUARE_LAMBDA: &str = "fun walk(pair: Pair<A, B>) {\n    (pair).each(\n        get = act@{ [next, substitutor] ->\n            return@act next\n        },\n        visit = { [symbol, _] -> visited.add(symbol) },\n    )\n    val list = arr[0]\n    run { [a: Int, b] -> a }\n}\n\ninline fun <T, K> T.traverseDepthFirstWithoutDuplicates(visit: (T) -> Boolean) {}\n";

    #[test]
    fn a_lambda_parameter_in_square_brackets_does_not_hide_the_declarations_below() {
        let tree = Kotlin.tree(SQUARE_LAMBDA);
        let names: Vec<_> = tree
            .children
            .iter()
            .filter(|child| child.kind == "method_declaration")
            .map(|child| child.child("name").map(|name| name.text.clone()))
            .collect();
        assert!(names.contains(&Some("traverseDepthFirstWithoutDuplicates".to_owned())), "{names:?}");
        assert!(Kotlin.syntax_errors(SQUARE_LAMBDA).is_empty());
        assert_eq!(square_destructuring(SQUARE_LAMBDA).len(), SQUARE_LAMBDA.len());
    }

    /// `IrUtils.kt` of `kotlin-compiler-embeddable`: two `is T if cond ->`
    /// guards in a `when`, and an extension function below them.
    const GUARDS: &str = "fun f(x: Any) = when (x) {\n    is IrPropertyReference if getter != null -> 1\n    is IrPropertyReference if field != null -> {\n        2\n    }\n    else -> 3\n}\n\nfun Any.toIrConst(startOffset: Int): Int = 0\n";

    /// The guard forms of [`when_guards`]: each one is rewritten, and its
    /// text keeps its length.
    fn guarded(text: &str) -> String {
        let out = when_guards(text).into_owned();
        assert_eq!(out.len(), text.len(), "{text:?}");
        out
    }

    #[test]
    fn a_when_guard_after_a_type_test_or_a_value_is_read_as_a_condition_list() {
        assert_eq!(guarded("when (x) { is A if c -> 1 }"), "when (x) { is A ,  c -> 1 }");
        assert_eq!(guarded("when (x) { !is A if c -> 1 }"), "when (x) { !is A ,  c -> 1 }");
        assert_eq!(guarded("when (x) { in r if c -> 1 }"), "when (x) { in r ,  c -> 1 }");
        assert_eq!(guarded("when (x) { !in r if c -> 1 }"), "when (x) { !in r ,  c -> 1 }");
        assert_eq!(guarded("when (x) { 1 if c -> 1 }"), "when (x) { 1 ,  c -> 1 }");
        assert_eq!(guarded("when (x) { \"s\" if c -> 1 }"), "when (x) { \"s\" ,  c -> 1 }");
        assert_eq!(guarded("when (x) { null if c -> 1 }"), "when (x) { null ,  c -> 1 }");
    }

    #[test]
    fn a_when_guard_on_the_next_line_and_an_else_if_guard_are_rewritten() {
        assert_eq!(guarded("when (x) {\n    is A\n        if c -> 1\n}"), "when (x) {\n    is A\n        ,  c -> 1\n}");
        let out = guarded("when (x) { is A else if c -> 1 }");
        assert!(!out.contains("else") && !out.contains("if"), "{out}");
        assert_eq!(out.len(), "when (x) { is A else if c -> 1 }".len());
    }

    #[test]
    fn a_line_break_after_a_guard_if_or_inside_else_if_does_not_end_the_guard() {
        assert_eq!(
            guarded("when (x) { !is Bar if\n    y -> 1 }"),
            "when (x) { !is Bar , \n    y -> 1 }"
        );
        let out = guarded("when (x) { is A else if\n    y -> 1 }");
        assert!(!out.contains("else") && !out.contains("if"), "{out}");
        let out = guarded("when (x) { is A else\n    if y -> 1 }");
        assert!(!out.contains("else") && !out.contains("if"), "{out}");
        assert_eq!(out.len(), "when (x) { is A else\n    if y -> 1 }".len());
    }

    #[test]
    fn a_guard_arrow_on_the_next_line_is_found() {
        assert_eq!(
            guarded("when (x) { is A if y\n    -> 1 }"),
            "when (x) { is A ,  y\n    -> 1 }"
        );
    }

    #[test]
    fn a_guard_with_brackets_and_lambdas_reaches_its_arrow() {
        assert_eq!(
            guarded("when (x) { is A if (a || b) && c -> 1 }"),
            "when (x) { is A ,  (a || b) && c -> 1 }"
        );
        assert_eq!(
            guarded("when (x) { is A if a\n    && b -> 1 }"),
            "when (x) { is A ,  a\n    && b -> 1 }"
        );
        assert_eq!(
            guarded("when (x) { is A if c.any { it -> it } -> 1 }"),
            "when (x) { is A ,  c.any { it -> it } -> 1 }"
        );
    }

    #[test]
    fn the_guards_of_a_when_do_not_hide_the_declaration_below_them() {
        let tree = Kotlin.tree(GUARDS);
        let names: Vec<_> = tree
            .children
            .iter()
            .filter(|child| child.kind == "method_declaration")
            .map(|child| child.child("name").map(|name| name.text.clone()))
            .collect();
        assert!(names.contains(&Some("toIrConst".to_owned())), "{names:?}");
        assert!(Kotlin.syntax_errors(GUARDS).is_empty());
        assert_eq!(guarded(GUARDS).len(), GUARDS.len());
    }

    #[test]
    fn text_that_is_not_a_when_guard_is_left_as_it_is() {
        for text in [
            "when (y) {\n    A -> if (x) 1 else 2\n    B -> 3\n}\n",
            "val x = when (y) {\n    0 -> if (a) 1 else if (b) 2 else 3\n}\n",
            "when (y) {\n    0 -> if (q) x else if (a) {\n        xs.map { x -> x }\n    } else 3\n}\n",
            "fun g(c: Boolean): Any {\n    return if (c) y as (A) -> B\n}\nval w = when (x) { else -> 0 }\n",
            "when (x) {\n    // is A if b -> nothing\n    else -> \"is A if b ->\"\n}\n",
        ] {
            assert!(
                matches!(when_guards(text), std::borrow::Cow::Borrowed(_)),
                "{text:?}"
            );
        }
    }

    fn kinds(node: &Syn, kind: &str, found: &mut Vec<String>) {
        if node.kind == kind {
            found.push(node.text.clone());
        }
        for child in &node.children {
            kinds(child, kind, found);
        }
    }

    #[test]
    fn a_prefix_operator_applies_to_the_whole_call() {
        let tree = Kotlin.tree("fun f(a: Foo) = !a.b.m(1)\n");
        let mut unary = Vec::new();
        kinds(&tree, "unary_expression", &mut unary);
        assert_eq!(unary, ["!a.b.m(1)"]);
        let mut calls = Vec::new();
        kinds(&tree, "method_invocation", &mut calls);
        assert_eq!(calls, ["a.b.m(1)"]);
    }

    #[test]
    fn a_catch_on_its_own_line_after_a_catch_block_keeps_the_members_of_the_class() {
        let text = "class A {\n  fun f() {\n    try {\n    } catch (e: X) {\n    }\n    catch (e: Y) {\n    }\n  }\n  fun g() {}\n}\n";
        let names: Vec<String> = Kotlin.outline(text).into_iter().map(|e| e.name).collect();
        assert!(names.contains(&"g".to_owned()), "{names:?}");
        assert!(Kotlin.syntax_errors(text).is_empty());
        let tree = Kotlin.tree(text);
        let mut methods = Vec::new();
        kinds(&tree, "method_declaration", &mut methods);
        assert_eq!(methods.len(), 2, "{methods:?}");
    }

    #[test]
    fn the_text_of_a_catch_on_its_own_line_keeps_every_line_and_column() {
        let text = "  }\n  catch (e: Y) {\n";
        let read = catch_lines(text);
        assert_eq!(read, "  }/*\n*/catch (e: Y) {\n");
        assert_eq!(read.len(), text.len() + 2);
        assert!(matches!(catch_lines("fun f() {}\n"), std::borrow::Cow::Borrowed(_)));
    }

    /// The valid forms of a `catch` parameter with a trailing comma (Kotlin
    /// grammar: `catchBlock`, `[{NL} ',']`). Each one is followed by a
    /// function whose parameter type must still be read.
    #[test]
    fn a_catch_parameter_with_a_trailing_comma_keeps_the_declarations_below() {
        let forms = [
            "try { } catch (e: Exception,) { }",
            "try { } catch (\n    @Suppress(\"x\")\n    e: Exception,\n) { }",
            "try { } catch (e: Exception\n    ,\n) { }",
            "try { } catch (@A @B e: Exception,) { }",
            "try { } catch (e: @A Exception,) { }",
            "try { } catch (e: Exception,) { } finally { }",
        ];
        for form in forms {
            let text = format!("fun a() {{\n    {form}\n}}\n\nfun target(x: Target) {{}}\n");
            let names: Vec<String> = Kotlin.outline(&text).into_iter().map(|e| e.name).collect();
            assert!(names.contains(&"target".to_owned()), "{form}: {names:?}");
            assert!(Kotlin.syntax_errors(&text).is_empty(), "{form}");
        }
    }

    #[test]
    fn a_call_with_arguments_and_a_trailing_lambda_is_one_call() {
        let tree = Kotlin.tree("fun f() = assert(\"x\") { s -> g(s) }\n");
        let mut calls = Vec::new();
        kinds(&tree, "method_invocation", &mut calls);
        assert_eq!(calls[0], "assert(\"x\") { s -> g(s) }");
        let mut wrapped = Vec::new();
        kinds(&tree, "call_expression", &mut wrapped);
        assert!(wrapped.is_empty());
    }

    #[test]
    fn a_name_in_backticks_is_the_name_inside() {
        let tree = Kotlin.tree("fun f() {\n  it.`is`(1)\n}\n");
        let mut names = Vec::new();
        kinds(&tree, "identifier", &mut names);
        assert!(names.contains(&"is".to_owned()), "{names:?}");
    }

    #[test]
    fn the_raw_tree_keeps_the_annotation_of_a_primary_constructor_on_a_line_of_its_own() {
        let text = "class Regex\n@PublishedApi\ninternal constructor(p: P) {\n  fun find() {}\n}\n";
        let tree = raw_tree(text).unwrap();
        let mut annotations = Vec::new();
        kinds(&tree, "annotation", &mut annotations);
        assert_eq!(annotations, vec!["@PublishedApi"]);
        let mut functions = Vec::new();
        kinds(&tree, "function_declaration", &mut functions);
        assert_eq!(functions, vec!["fun find() {}"]);
    }

    #[test]
    fn actual_annotation_classes_of_the_stdlib_are_classes_in_the_tree() {
        let text = "package kotlin.jvm\n\n@Target(FIELD)\n@Retention(AnnotationRetention.SOURCE)\n@MustBeDocumented\npublic actual annotation class Volatile\n\n/** doc */\n@Target(FIELD)\n@Retention(AnnotationRetention.SOURCE)\n@MustBeDocumented\npublic actual annotation class Transient\n";
        let tree = Kotlin.tree(text);
        let mut names = Vec::new();
        for class in tree
            .children
            .iter()
            .filter(|c| c.kind == "class_declaration")
        {
            names.push(
                class
                    .child("name")
                    .map(|name| (name.text.clone(), name.start.line)),
            );
        }
        assert_eq!(
            names,
            vec![
                Some(("Volatile".to_owned(), 5)),
                Some(("Transient".to_owned(), 11))
            ]
        );
    }

    #[test]
    fn an_annotation_alone_on_a_line_before_a_primary_constructor_keeps_the_body() {
        let text = "class Regex\n@PublishedApi\ninternal constructor(p: P) {\n  fun find() {}\n}\n";
        let tree = Kotlin.tree(text);
        let mut methods = Vec::new();
        kinds(&tree, "method_declaration", &mut methods);
        assert_eq!(methods, vec!["fun find() {}"]);
    }
}

/// A file this large (the stdlib's generated `_Arrays.kt` is 900 KB) is read
/// in several pieces at once: the grammar takes seconds on it.
const LARGE_FILE: usize = 200_000;

/// The file read as pieces cut where a top-level declaration ends, each
/// parsed on its own thread and put behind blank lines up to where it begins
/// (so every position is the file's), the declarations of all of them side
/// by side under one root. `None` where there is no place to cut.
fn chunked_tree(text: &str) -> Option<Syn> {
    let cuts = cut_points(
        text,
        std::thread::available_parallelism().map_or(2, |n| n.get().min(4)),
    );
    if cuts.is_empty() {
        return None;
    }
    // Each piece begins at the declaration before the one it is cut at, so
    // the grammar reads the first one it keeps as it reads it in the file.
    let mut starts = vec![(0, 0)];
    starts.extend(cuts);
    let mut ends: Vec<usize> = starts[1..].iter().map(|(_, cut)| *cut).collect();
    ends.push(text.len());
    let pieces: Vec<Option<Syn>> = std::thread::scope(|scope| {
        let workers: Vec<_> = starts
            .iter()
            .zip(&ends)
            .map(|(&(context, cut), &end)| {
                scope.spawn(move || {
                    let lines = text[..context].matches('\n').count();
                    let piece = format!("{}{}", "\n".repeat(lines), &text[context..end]);
                    let mut tree = GRAMMAR.snapshot(&piece).map(|tree| lower::lower(&tree))?;
                    let first_line = text[..cut].matches('\n').count() as u32;
                    tree.children.retain(|child| child.start.line >= first_line);
                    Some(tree)
                })
            })
            .collect();
        workers
            .into_iter()
            .map(|worker| worker.join().ok().flatten())
            .collect()
    });
    let mut pieces = pieces.into_iter();
    let mut root = pieces.next()??;
    for piece in pieces {
        let piece = piece?;
        root.end = piece.end;
        root.children.extend(piece.children);
    }
    root.text = text.to_owned();
    Some(root)
}

/// Where, in `count` pieces of about the same size, the file may be cut: at
/// a line that begins a KDoc comment after a blank line that follows a line
/// holding only the `}` that closes the one before.
fn cut_points(text: &str, count: usize) -> Vec<(usize, usize)> {
    let mut cuts = Vec::new();
    let mut want = text.len() / count.max(1);
    let (mut previous, mut before) = ("", "");
    let mut offset = 0;
    let mut last_doc = 0;
    for line in text.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if offset >= want
            && cuts.len() + 1 < count
            && before == "}"
            && previous.is_empty()
            && bare.starts_with("/**")
        {
            cuts.push((last_doc, offset));
            want = offset + text.len() / count;
        }
        if bare.starts_with("/**") && !(offset >= want && previous.is_empty() && before == "}") {
            last_doc = offset;
        }
        before = previous;
        previous = bare;
        offset += line.len();
    }
    cuts
}

#[cfg(test)]
mod chunk_tests {
    use super::*;

    fn generated(count: usize) -> String {
        let mut text = String::from("package demo\n\nimport kotlin.jvm.*\n\n");
        for index in 0..count {
            text.push_str(&format!(
                "/**\n * Does `{index}`.\n */\n@Suppress(\"X\")\npublic fun <T> Array<out T>.f{index}(block: (T) -> Boolean): Int {{\n    return 1\n}}\n\n"
            ));
        }
        text
    }

    #[test]
    fn a_file_read_in_pieces_is_the_tree_of_the_file_read_whole() {
        let text = generated(60);
        let whole = GRAMMAR
            .snapshot(&text)
            .map(|tree| lower::lower(&tree))
            .expect("parses");
        let pieces = chunked_tree(&text).expect("cut");
        let kinds = |tree: &Syn| {
            tree.children
                .iter()
                .map(|child| format!("{}@{}", child.kind, child.start.line))
                .collect::<Vec<_>>()
                .join(" ")
        };
        let (a, b) = (kinds(&pieces), kinds(&whole));
        let at = a.chars().zip(b.chars()).take_while(|(x, y)| x == y).count();
        assert!(
            a == b,
            "differ at {at}: {} | {}",
            &a[at.saturating_sub(60)..(at + 60).min(a.len())],
            &b[at.saturating_sub(60)..(at + 60).min(b.len())]
        );
        assert_eq!(
            (pieces.start, pieces.end),
            (whole.start, whole.end),
            "root span"
        );
        assert_eq!(pieces.kind, whole.kind);
        for (left, right) in pieces.children.iter().zip(&whole.children) {
            assert_eq!(format!("{left:?}"), format!("{right:?}"));
        }
    }
}
