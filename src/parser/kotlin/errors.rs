//! The syntax errors the Kotlin compiler's parser reports where a call's
//! `)` is missing. tree-sitter recovers from them differently (it reports
//! the first token it could not place), so these shapes are read off the
//! tokens: the parentheses a file opens and where each is left open.

use super::super::{Finding, position_of};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Open(char),
    Close(char),
    Comma,
    Arrow,
    Fun,
    /// `else`.
    Else,
    /// `val` or `var`.
    Property,
    Other,
}

pub(super) struct Token {
    kind: Kind,
    pub(super) start: usize,
    pub(super) end: usize,
    /// A line break lies between this token and the one before it.
    pub(super) after_newline: bool,
}

/// The errors of a file whose call parentheses are left open, or none where
/// the file is not of that shape.
pub(super) fn open_calls(text: &str) -> Vec<Finding> {
    let Some(tokens) = tokens(text) else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    let mut open: Vec<char> = Vec::new();
    let mut previous_end = 0;
    let mut index = 0;
    let report = |message: &str, offset: usize, findings: &mut Vec<Finding>| {
        findings.push(Finding {
            at: position_of(text, offset),
            end: None,
            message: message.to_owned(),
        });
    };
    while index < tokens.len() {
        let token = &tokens[index];
        let before = index.checked_sub(1).map(|at| tokens[at].kind);
        match token.kind {
            Kind::Open(bracket) => open.push(bracket),
            Kind::Close(')') => {
                if open.pop() != Some('(') {
                    return Vec::new();
                }
            }
            Kind::Close('}') => {
                // `fail(` then `}`: the argument is what is missing, at the
                // brace, as for a `,` or `->` there.
                if open.last() == Some(&'(')
                    && matches!(before, Some(Kind::Open('(')) | Some(Kind::Comma))
                {
                    report("Expecting an argument", token.start, &mut findings);
                    open.pop();
                }
                while open.last() == Some(&'(') {
                    open.pop();
                    report("Expecting ')'", previous_end, &mut findings);
                }
                if open.pop() != Some('{') {
                    return Vec::new();
                }
            }
            Kind::Close(_) => {
                if open.pop() != Some('[') {
                    return Vec::new();
                }
            }
            Kind::Comma => {
                if open.last() == Some(&'(')
                    && matches!(before, Some(Kind::Open('(')) | Some(Kind::Comma))
                {
                    report("Expecting an argument", token.start, &mut findings);
                }
            }
            // A `when` branch's `->` where an argument is wanted: the parser
            // names the argument that is missing and goes on past the call.
            Kind::Arrow => {
                if open.last() == Some(&'(')
                    && matches!(before, Some(Kind::Open('(')) | Some(Kind::Comma))
                {
                    report("Expecting an argument", token.start, &mut findings);
                    open.pop();
                }
            }
            // `else` of a `when` where an argument is wanted: it cannot be
            // one, so the parser names the argument that is missing, takes
            // the `else` for what should have closed the call, and then
            // finds no condition before the branch's `->`.
            Kind::Else => {
                if open.last() == Some(&'(')
                    && matches!(before, Some(Kind::Open('(')) | Some(Kind::Comma))
                    && let Some(arrow) = tokens
                        .get(index + 1)
                        .filter(|next| next.kind == Kind::Arrow)
                {
                    report("Expecting an argument", token.start, &mut findings);
                    report_range(text, token.start, token.end, "Expecting ')'", &mut findings);
                    let message = "Expecting an expression, is-condition or in-condition";
                    report_range(text, arrow.start, arrow.start + 1, message, &mut findings);
                    open.pop();
                    previous_end = arrow.end;
                    index += 2;
                    continue;
                }
            }
            Kind::Fun => {
                let argument_ends = !matches!(before, Some(Kind::Open('(')) | Some(Kind::Comma));
                if open.last() == Some(&'(') && token.after_newline && argument_ends {
                    report("Expecting ','", previous_end, &mut findings);
                    let Some(next) = anonymous_function_end(&tokens, index) else {
                        return Vec::new();
                    };
                    previous_end = tokens[next - 1].end;
                    index = next;
                    continue;
                }
            }
            // A property cannot be an argument: the parser closes the call
            // at its keyword and reads the rest of the line as stray code.
            Kind::Property => {
                let argument_ends = !matches!(before, Some(Kind::Open('(')) | Some(Kind::Comma));
                if open.as_slice() == ['(']
                    && token.after_newline
                    && argument_ends
                    && let Some(rest) = stray_property(text, token)
                {
                    report_range(text, token.start, token.end, "Expecting ')'", &mut findings);
                    findings.extend(rest);
                    return findings;
                }
            }
            Kind::Other => {}
        }
        previous_end = token.end;
        index += 1;
    }
    while open.last() == Some(&'(') {
        open.pop();
        report("Expecting ')'", previous_end, &mut findings);
    }
    if !open.is_empty() {
        // Braces left open are reported by the parser as well, differently.
        return Vec::new();
    }
    findings
}

fn report_range(text: &str, start: usize, end: usize, message: &str, out: &mut Vec<Finding>) {
    out.push(Finding {
        at: position_of(text, start),
        end: Some(position_of(text, end)),
        message: message.to_owned(),
    });
}

/// A piece of text after the `val` that closed a call: a word, a string
/// quote, a string's content or one other character.
struct Piece {
    start: usize,
    end: usize,
    /// First piece of its line.
    line_start: bool,
}

/// The pieces of `text` from `from` to its end; comments are skipped and a
/// string is its two quotes and what lies between them.
fn pieces(text: &str, from: usize) -> Vec<Piece> {
    let bytes = text.as_bytes();
    let mut pieces = Vec::new();
    let mut index = from;
    let mut newline = false;
    let mut push = |start: usize, end: usize, newline: &mut bool| {
        pieces.push(Piece {
            start,
            end,
            line_start: *newline,
        });
        *newline = false;
    };
    while index < bytes.len() {
        let byte = bytes[index];
        let start = index;
        if byte == b'\n' {
            newline = true;
            index += 1;
        } else if byte.is_ascii_whitespace() {
            index += 1;
        } else if bytes[index..].starts_with(b"//") {
            while index < bytes.len() && bytes[index] != b'\n' {
                index += 1;
            }
        } else if bytes[index..].starts_with(b"/*") {
            let close = text[index + 2..]
                .find("*/")
                .map_or(bytes.len(), |at| index + 4 + at);
            newline |= text[index..close].contains('\n');
            index = close;
        } else if byte == b'"' {
            push(start, start + 1, &mut newline);
            index += 1;
            while index < bytes.len() && bytes[index] != b'"' && bytes[index] != b'\n' {
                index += 1;
            }
            if index > start + 1 {
                push(start + 1, index, &mut newline);
            }
            if bytes.get(index) == Some(&b'"') {
                push(index, index + 1, &mut newline);
                index += 1;
            }
        } else if byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80 {
            while index < bytes.len()
                && (bytes[index].is_ascii_alphanumeric()
                    || bytes[index] == b'_'
                    || bytes[index] >= 0x80)
            {
                index += 1;
            }
            push(start, index, &mut newline);
        } else {
            index += 1;
            push(start, index, &mut newline);
        }
    }
    pieces
}

/// The errors after the `val` of `val <T> List<T>.name: Type` that closes a
/// call: the `<` and `>` of the receiver's type arguments are not an element
/// each, and every piece up to the next declaration is not a top level
/// declaration. `None` where the property is not written that way.
fn stray_property(text: &str, keyword: &Token) -> Option<Vec<Finding>> {
    let pieces = pieces(text, keyword.end);
    let word = |piece: &Piece| &text[piece.start..piece.end];
    let mut at = 0;
    let mut findings = Vec::new();
    // The property's own type parameters. A bound (`<T : Bound>`) is no type
    // argument: the parser reads `val < T` as a comparison and the rest is
    // stray code.
    if word(pieces.get(at)?) == "<" {
        let mut close = at;
        while word(pieces.get(close)?) != ">" {
            close += 1;
        }
        if pieces[at..close].iter().any(|piece| word(piece) == ":") {
            return Some(stray_code(text, &pieces, at + 2));
        }
        at = close + 1;
    }
    // The receiver, with the type arguments the parser takes for operators.
    pieces
        .get(at)
        .filter(|piece| word(piece).as_bytes()[0].is_ascii_alphabetic())?;
    at += 1;
    if word(pieces.get(at)?) != "<" {
        return None;
    }
    let mut open = at;
    while word(pieces.get(at)?) != ">" {
        at += 1;
    }
    for bracket in [open, at] {
        let piece = &pieces[bracket];
        report_range(
            text,
            piece.start,
            piece.end,
            "Expecting an element",
            &mut findings,
        );
    }
    open = at + 1;
    // `.name`, which the parser does read.
    if word(pieces.get(open)?) != "." {
        return None;
    }
    pieces.get(open + 2..)?;
    findings.extend(stray_code(text, &pieces, open + 2));
    Some(findings)
}

/// The pieces from `from` up to the next declaration, each one "not a top
/// level declaration"; a `{` is an empty error at the brace, and its block
/// is read as one function literal.
fn stray_code(text: &str, pieces: &[Piece], from: usize) -> Vec<Finding> {
    let mut findings = Vec::new();
    let mut depth = 0;
    for piece in pieces.get(from..).unwrap_or_default() {
        let word = &text[piece.start..piece.end];
        let starts_declaration = piece.line_start
            && depth == 0
            && matches!(
                word,
                "fun" | "val" | "var" | "class" | "object" | "interface" | "infix"
            );
        if starts_declaration {
            break;
        }
        match word {
            "{" if depth == 0 => {
                report_range(
                    text,
                    piece.start,
                    piece.start,
                    "Expecting a top level declaration",
                    &mut findings,
                );
                depth = 1;
                continue;
            }
            "{" if depth > 0 => depth += 1,
            "}" if depth > 0 => depth -= 1,
            _ if depth > 0 => {}
            _ => report_range(
                text,
                piece.start,
                piece.end,
                "Expecting a top level declaration",
                &mut findings,
            ),
        }
    }
    findings
}

/// The index of the token after the function `fun` begins at: its
/// parameters, then a block or an expression running to the end of its line.
fn anonymous_function_end(tokens: &[Token], fun: usize) -> Option<usize> {
    let mut index = fun + 1;
    let mut depth = 0i32;
    let mut parameters_closed = false;
    while index < tokens.len() {
        match tokens[index].kind {
            Kind::Open('(') | Kind::Open('[') => depth += 1,
            Kind::Close(')') | Kind::Close(']') => {
                depth -= 1;
                if depth == 0 {
                    parameters_closed = true;
                    index += 1;
                    break;
                }
            }
            _ => {}
        }
        index += 1;
    }
    if !parameters_closed {
        return None;
    }
    let mut depth = 0i32;
    let mut seen_body = false;
    while index < tokens.len() {
        let token = &tokens[index];
        if seen_body && depth == 0 && token.after_newline {
            return Some(index);
        }
        match token.kind {
            Kind::Open(_) => depth += 1,
            Kind::Close(_) => {
                depth -= 1;
                if depth < 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
        seen_body = true;
        index += 1;
        if depth == 0 && matches!(tokens[index - 1].kind, Kind::Close('}')) && seen_body {
            // A block body ends at its brace.
            if tokens.get(index).is_none_or(|next| next.after_newline) {
                return Some(index);
            }
        }
    }
    Some(index)
}

/// The tokens of `text` that matter here: brackets, commas and `fun`;
/// comments and the insides of strings and characters are skipped.
pub(super) fn tokens(text: &str) -> Option<Vec<Token>> {
    let bytes = text.as_bytes();
    let mut tokens = Vec::new();
    let mut index = 0;
    let mut newline = false;
    while index < bytes.len() {
        let byte = bytes[index];
        let start = index;
        match byte {
            b'\n' => {
                newline = true;
                index += 1;
                continue;
            }
            b' ' | b'\t' | b'\r' => {
                index += 1;
                continue;
            }
            b'/' if bytes.get(index + 1) == Some(&b'/') => {
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                continue;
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
                        if bytes[index] == b'\n' {
                            newline = true;
                        }
                        index += 1;
                    }
                }
                continue;
            }
            b'"' => {
                index = skip_string(bytes, index)?;
                tokens.push(Token {
                    kind: Kind::Other,
                    start,
                    end: index,
                    after_newline: newline,
                });
                newline = false;
                continue;
            }
            b'\'' => {
                index += 1;
                while index < bytes.len() && bytes[index] != b'\'' {
                    if bytes[index] == b'\\' {
                        index += 1;
                    }
                    index += 1;
                }
                index += 1;
                tokens.push(Token {
                    kind: Kind::Other,
                    start,
                    end: index.min(bytes.len()),
                    after_newline: newline,
                });
                newline = false;
                continue;
            }
            _ => {}
        }
        let kind = match byte {
            b'(' | b'[' | b'{' => {
                index += 1;
                Kind::Open(byte as char)
            }
            b')' | b']' | b'}' => {
                index += 1;
                Kind::Close(byte as char)
            }
            b',' => {
                index += 1;
                Kind::Comma
            }
            b'-' if bytes.get(index + 1) == Some(&b'>') => {
                index += 2;
                Kind::Arrow
            }
            _ if byte.is_ascii_alphanumeric() || byte == b'_' || byte >= 0x80 => {
                while index < bytes.len()
                    && (bytes[index].is_ascii_alphanumeric()
                        || bytes[index] == b'_'
                        || bytes[index] >= 0x80)
                {
                    index += 1;
                }
                if &text[start..index] == "fun" {
                    Kind::Fun
                } else if &text[start..index] == "else" {
                    Kind::Else
                } else if matches!(&text[start..index], "val" | "var") {
                    Kind::Property
                } else {
                    Kind::Other
                }
            }
            _ => {
                index += 1;
                Kind::Other
            }
        };
        tokens.push(Token {
            kind,
            start,
            end: index,
            after_newline: newline,
        });
        newline = false;
    }
    Some(tokens)
}

/// Just past the string that begins at `start`, templates included.
pub(super) fn skip_string(bytes: &[u8], start: usize) -> Option<usize> {
    if bytes[start..].starts_with(b"\"\"\"") {
        let mut index = start + 3;
        while index < bytes.len() {
            if bytes[index..].starts_with(b"\"\"\"") {
                index += 3;
                while bytes.get(index) == Some(&b'"') {
                    index += 1;
                }
                return Some(index);
            }
            index += 1;
        }
        return None;
    }
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => return Some(index + 1),
            b'\n' => return None,
            b'$' if bytes.get(index + 1) == Some(&b'{') => {
                let mut depth = 0;
                while index < bytes.len() {
                    match bytes[index] {
                        b'{' => depth += 1,
                        b'}' => {
                            depth -= 1;
                            if depth == 0 {
                                index += 1;
                                break;
                            }
                        }
                        b'"' => index = skip_string(bytes, index)? - 1,
                        _ => {}
                    }
                    index += 1;
                }
            }
            _ => index += 1,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::open_calls;

    fn messages(text: &str) -> Vec<(u32, u32, String)> {
        open_calls(text)
            .into_iter()
            .map(|finding| (finding.at.line, finding.at.column, finding.message))
            .collect()
    }

    #[test]
    fn a_declaration_after_an_open_call_is_taken_for_an_argument() {
        let text = "fun a() =\n    check(\"none\"\n\nfun b() =\n    check(\"x\")\n";
        assert_eq!(
            messages(text),
            vec![
                (1, 16, "Expecting ','".to_owned()),
                (4, 14, "Expecting ')'".to_owned())
            ]
        );
    }

    #[test]
    fn a_property_with_a_getter_after_an_open_call() {
        let text =
            "fun a() =\n    pick(\"x\" { 1 }\n\nval <T> List<T>.out: String\n    get() = \"o\"\n";
        let found = messages(text);
        assert_eq!(found[0], (3, 0, "Expecting ')'".to_owned()));
        assert_eq!(found[1], (3, 12, "Expecting an element".to_owned()));
        assert_eq!(found[2], (3, 14, "Expecting an element".to_owned()));
        assert_eq!(found.len(), 3 + 9);
    }

    #[test]
    fn a_bounded_property_after_an_open_call_is_a_comparison_then_stray_code() {
        let text = "fun a() =\n    pick(\"x\" { 1 }\n\nval <T : B> L<T>.o: S\n  get() = g(\"a\") { o }\ninfix fun z() = 1\n";
        let found = messages(text);
        assert_eq!(found[0], (3, 0, "Expecting ')'".to_owned()));
        assert_eq!(
            found[1],
            (3, 7, "Expecting a top level declaration".to_owned())
        );
        // `{` is an empty error; its block and the next `infix fun` are not reported.
        assert_eq!(
            found.last(),
            Some(&(4, 17, "Expecting a top level declaration".to_owned()))
        );
    }

    #[test]
    fn an_arrow_where_an_argument_is_wanted() {
        let text = "fun f(names: List<String>) =\n    when {\n        names.isEmpty( -> {\n            true\n        }\n        else -> false\n    }\n";
        assert_eq!(
            messages(text),
            vec![(2, 23, "Expecting an argument".to_owned())]
        );
    }

    #[test]
    fn an_empty_argument_and_a_call_left_open_in_a_lambda() {
        let text =
            "fun f() {\n    g {\n        h(\n            t(,\n            x\n        )\n    }\n}\n";
        assert_eq!(
            messages(text),
            vec![
                (3, 14, "Expecting an argument".to_owned()),
                (5, 9, "Expecting ')'".to_owned())
            ]
        );
    }

    #[test]
    fn a_brace_where_an_argument_is_wanted() {
        let text = "fun f(v: Int) {\n    when {\n        else -> fail(\n    }\n}\n";
        assert_eq!(
            messages(text),
            vec![(3, 4, "Expecting an argument".to_owned())]
        );
    }

    #[test]
    fn an_else_where_an_argument_is_wanted() {
        let found = messages(
            "fun f(v: Int) {\n    when {\n        v > 0 -> pass(\n        else -> fail()\n    }\n}\n",
        );
        let branch = "Expecting an expression, is-condition or in-condition".to_owned();
        assert_eq!(
            found,
            vec![
                (3, 8, "Expecting an argument".to_owned()),
                (3, 8, "Expecting ')'".to_owned()),
                (3, 13, branch),
            ]
        );
    }

    #[test]
    fn balanced_code_has_no_errors() {
        assert!(messages("fun f() { g(\"a(\", 1) }\n").is_empty());
    }
}
