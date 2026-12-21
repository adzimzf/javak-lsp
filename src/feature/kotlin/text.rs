//! Where the cursor is in Kotlin text: in a comment, in the text of a
//! string, or in the code of a string template (`"${value.name}"`).

use crate::parser::Position;

/// Where the scan is. A `${` opens code inside a string, and that code
/// closes at its matching `}`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Code; the number of its `{` still open.
    Code(u32),
    Text,
    RawText,
    LineComment,
    /// A block comment; Kotlin nests them.
    BlockComment(u32),
}

/// Whether `at` is in a comment or in the text of a string. The code of a
/// string template is neither.
pub fn in_comment_or_string(text: &str, at: Position) -> bool {
    let mut offset = 0;
    for (number, line) in text.split_inclusive('\n').enumerate() {
        if number == at.line as usize {
            let column: usize = line.chars().take(at.column as usize).map(char::len_utf8).sum();
            offset += column;
            break;
        }
        offset += line.len();
    }
    let written: Vec<char> = text.get(..offset.min(text.len())).unwrap_or(text).chars().collect();
    let mut modes = vec![Mode::Code(0)];
    let mut index = 0;
    while index < written.len() {
        let here = written[index];
        let next = written.get(index + 1).copied();
        let mode = modes.last().copied().unwrap_or(Mode::Code(0));
        index += 1;
        match mode {
            Mode::LineComment => {
                if here == '\n' {
                    modes.pop();
                }
            }
            Mode::BlockComment(depth) => {
                if here == '/' && next == Some('*') {
                    index += 1;
                    set_top(&mut modes, Mode::BlockComment(depth + 1));
                } else if here == '*' && next == Some('/') {
                    index += 1;
                    if depth == 0 {
                        modes.pop();
                    } else {
                        set_top(&mut modes, Mode::BlockComment(depth - 1));
                    }
                }
            }
            Mode::Text | Mode::RawText => {
                let raw = mode == Mode::RawText;
                if here == '\\' && !raw {
                    index += 1;
                } else if here == '$' && next == Some('{') {
                    index += 1;
                    modes.push(Mode::Code(0));
                } else if here == '\n' && !raw {
                    // A string of one line ends with it.
                    modes.pop();
                } else if here == '"' && !raw {
                    modes.pop();
                } else if here == '"' && written[index..].starts_with(&['"', '"']) {
                    index += 2;
                    while written.get(index) == Some(&'"') {
                        index += 1;
                    }
                    modes.pop();
                }
            }
            Mode::Code(open) => match here {
                '/' if next == Some('/') => {
                    index += 1;
                    modes.push(Mode::LineComment);
                }
                '/' if next == Some('*') => {
                    index += 1;
                    modes.push(Mode::BlockComment(0));
                }
                '"' if written[index..].starts_with(&['"', '"']) => {
                    index += 2;
                    modes.push(Mode::RawText);
                }
                '"' => modes.push(Mode::Text),
                '\'' => index += character_literal_length(&written[index..]),
                '{' => set_top(&mut modes, Mode::Code(open + 1)),
                '}' if open > 0 => set_top(&mut modes, Mode::Code(open - 1)),
                // The `}` that ends a template: back in its string.
                '}' if modes.len() > 1 => {
                    modes.pop();
                }
                _ => {}
            },
        }
    }
    !matches!(modes.last(), Some(Mode::Code(_)))
}

fn set_top(modes: &mut [Mode], mode: Mode) {
    if let Some(top) = modes.last_mut() {
        *top = mode;
    }
}

/// How many characters after the opening `'` the character literal takes
/// (`'a'`, `'"'`, `'\n'`, `'\u0041'`); none when the `'` is not one.
fn character_literal_length(after: &[char]) -> usize {
    let closing = after.iter().take(8).position(|&c| c == '\'');
    match (after.first(), closing) {
        (Some('\\'), Some(at)) => at + 1,
        (Some(_), Some(1)) => 2,
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cursor is the `|` of `source`.
    fn inside(source: &str) -> bool {
        let at_byte = source.find('|').unwrap();
        let before = &source[..at_byte];
        let line = before.matches('\n').count() as u32;
        let column = before.rsplit('\n').next().unwrap().chars().count() as u32;
        in_comment_or_string(&source.replacen('|', "", 1), Position { line, column })
    }

    #[test]
    fn code_is_not_text() {
        assert!(!inside("val a = it.na|"));
    }

    #[test]
    fn a_string_and_a_comment_are_text() {
        assert!(inside("val a = \"hello wor|"));
        assert!(inside("val a = 1 // note |"));
        assert!(inside("/* one\n two | */"));
        assert!(inside("val a = \"\"\"one\ntwo |"));
    }

    #[test]
    fn a_template_is_code() {
        assert!(!inside("val a = \"x ${it.na|"));
        assert!(!inside("val a = \"x ${it.name.initials()} ${it.na|"));
        assert!(!inside("val a = \"\"\"x\n ${it.na|"));
        assert!(!inside("val a = \"x ${map { \"y\" }.si|"));
    }

    #[test]
    fn text_after_a_template_is_text() {
        assert!(inside("val a = \"x ${it.name} wor|"));
        assert!(inside("val a = \"x ${f(\"y\")} wor|"));
        assert!(inside("val a = \"x ${it.name{}} wor|"));
    }

    #[test]
    fn a_quote_in_a_character_is_not_a_string() {
        assert!(!inside("val a = '\"'; it.na|"));
        assert!(!inside("val a = '\\''; it.na|"));
    }

    #[test]
    fn a_comment_ends_with_its_line() {
        assert!(!inside("// note\nval a = it.na|"));
    }
}
