use super::html::{MORE_SPACE, decode_entities};
use super::tables::{TABLE_START, link_width};
use super::*;

/// `text` with each single line break between an `open` and the `close`
/// after it marked as one to keep ([`KEPT_BREAK`]), the space around it
/// gone: `<i>interrupted\n status</i>` reads `*interrupted\nstatus*`.
pub(super) fn with_lines_kept_in(text: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        let inside_from = start + open.len();
        let Some(length) = rest[inside_from..].find(close) else {
            break;
        };
        out.push_str(&rest[..inside_from]);
        let inside = &rest[inside_from..inside_from + length];
        if inside.contains('\n') && !inside.contains("\n\n") {
            let mut pieces = inside.split('\n');
            out.push_str(pieces.next().unwrap_or_default().trim_end());
            for piece in pieces {
                out.push(KEPT_BREAK);
                out.push_str(piece.trim_start());
            }
        } else {
            out.push_str(inside);
        }
        rest = &rest[inside_from + length..];
    }
    out.push_str(rest);
    out
}

/// `text` with the line breaks between each `open` and the `close` after
/// it joined into a space:`<cite>Hacker's\nDelight</cite>` reads
/// `<cite>Hacker's Delight</cite>`.
pub(super) fn with_lines_joined_in(text: &str, open: &str, close: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(open) {
        let inside_from = start + open.len();
        let Some(length) = rest[inside_from..].find(close) else {
            break;
        };
        out.push_str(&rest[..inside_from]);
        let inside = &rest[inside_from..inside_from + length];
        if inside.contains('\n') {
            let mut pieces = inside.split('\n').map(str::trim);
            let mut joined = pieces.next().unwrap_or_default().to_owned();
            for piece in pieces {
                joined.push(' ');
                joined.push_str(piece);
            }
            // The space at either end of the element stays.
            if inside.starts_with(char::is_whitespace) {
                out.push(' ');
            }
            out.push_str(joined.trim());
            if inside.ends_with(char::is_whitespace) {
                out.push(' ');
            }
        } else {
            out.push_str(inside);
        }
        rest = &rest[inside_from + length..];
    }
    out.push_str(rest);
    out
}

/// `<h1>` and `<h2>` headings as a line of text and a line of `=` or `-`
/// as long under it.
pub(super) fn setext_headings(text: &str) -> String {
    let mut out = text.to_owned();
    for (level, mark) in [(1, '='), (2, '-')] {
        let (open, close) = (format!("<h{level}>"), format!("</h{level}>"));
        let mut result = String::new();
        let mut rest = out.as_str();
        while let Some(start) = rest.find(&open) {
            let Some(end) = rest[start..].find(&close).map(|at| start + at) else {
                break;
            };
            result.push_str(&rest[..start]);
            let inner = rest[start + open.len()..end].trim();
            // The mark of two blank lines before it ([`MORE_SPACE`]) is not
            // part of the heading's text.
            let marked = inner.strip_prefix(MORE_SPACE);
            let heading = marked.map_or_else(
                || inner.to_owned(),
                |text| format!("{MORE_SPACE}{}", text.trim_start()),
            );
            let inner = heading.as_str();
            let mut plain = String::new();
            let mut in_tag = false;
            for character in inner.chars() {
                match character {
                    '<' => in_tag = true,
                    '>' if in_tag => in_tag = false,
                    _ if !in_tag => plain.push(character),
                    _ => {}
                }
            }
            let width = decode_entities(&plain.replace(MORE_SPACE, ""))
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .count();
            // The underline is as long as the heading written in Markdown,
            // so the marks of its emphasis and code count too.
            let marks: usize = [
                ("<i>", 2),
                ("<em>", 2),
                ("<b>", 4),
                ("<strong>", 4),
                ("<code>", 2),
                ("<tt>", 2),
            ]
            .iter()
            .map(|(tag, length)| inner.matches(tag).count() * length)
            .sum();
            let width = width + marks;
            result.push_str(&format!(
                "\n\n{inner}\n{}\n\n",
                mark.to_string().repeat(width.max(3))
            ));
            rest = &rest[end + close.len()..];
        }
        result.push_str(rest);
        out = result;
    }
    out
}

/// Whether the paragraph that `before` ends in starts with a `<p>`
/// ([`BLOCK_MARK`]).
fn in_paragraph_element(before: &[char]) -> bool {
    let start = before
        .windows(2)
        .rposition(|pair| pair == ['\n', '\n'])
        .map_or(0, |at| at + 2);
    before
        .get(start..)
        .is_some_and(|paragraph| paragraph.first().is_some_and(|first| *first == BLOCK_MARK))
}

/// What jdtls's converter writes after the emphasis a closing tag leaves a
/// mark of ([`inline_html_to_markdown`]): a space where punctuation follows
/// (`*interrupted* .`); after `<i>` a full stop only where the line goes on.
pub(super) fn spaced_before_punctuation(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    for (index, character) in characters.iter().enumerate() {
        if *character != '\u{e000}' && *character != '\u{e001}' {
            out.push(*character);
            continue;
        }
        let next = characters.get(index + 1).copied();
        // What follows in the paragraph: jdtls's converter puts its space
        // where an element follows the text in the same parent.
        let rest_of_paragraph = || -> String {
            characters[index + 1..]
                .iter()
                .collect::<String>()
                .split("\n\n")
                .next()
                .unwrap_or_default()
                .to_owned()
        };
        let spaced = match next {
            // A full stop after an `<i>` is spaced unless the line ends there
            // or it is followed by two spaces (a sentence's end), where an
            // element follows the `<i>` in its parent: here, a link, code or
            // more emphasis later in the paragraph.
            Some('.') if *character == '\u{e001}' => {
                let sentence_end = characters.get(index + 2) == Some(&' ')
                    && characters.get(index + 3) == Some(&' ');
                let rest = rest_of_paragraph();
                let element_follows = rest.contains("{@")
                    || rest.contains('`')
                    || rest.contains("](")
                    || rest.contains('\u{e002}');
                // The full stop ends the paragraph, not just its line, where
                // nothing but space or a closing `)` follows it
                // (`<i>coded character set</i>.)`).
                let text_follows = rest
                    .chars()
                    .skip(1)
                    .any(|after| !after.is_whitespace() && after != ')');
                if text_follows {
                    !sentence_end || element_follows
                } else {
                    // Ending the paragraph, it is spaced in the opening
                    // sentence of a comment (`<i>POSIX character
                    // classes</i>.` reads `*POSIX character classes* .`),
                    // not in a `<p>` paragraph.
                    !in_paragraph_element(&characters[..index])
                }
            }
            // After other emphasis a full stop is spaced, except in a `<p>`
            // paragraph: jdtls writes `<b>case sensitive</b>. By default`
            // of a `<p>` as it is, and `Test it. <b>Case insensitive</b>.`
            // of a description with `**Case insensitive** .`.
            Some('.') => !in_paragraph_element(&characters[..index]),
            Some(punctuation) => matches!(punctuation, ',' | ';' | ':' | ')' | '-'),
            None => false,
        };
        if spaced {
            out.push(' ');
        }
    }
    out
}

/// What marks an `<i>` that ends with an anchor ([`inline_html_to_markdown`]).
pub(super) const LINKED_EMPHASIS: char = '\u{e020}';

/// A backtick the text has, to be escaped ([`escaped_markdown`]).
pub(super) const BACKTICK: char = '\u{e003}';

/// A `*` the converter writes (emphasis, a bullet), not one the text has:
/// those are escaped ([`escaped_markdown`]).
pub(super) const STAR: char = '\u{e002}';

/// A line break that stays wherever it is: in the text of a link.
pub(super) const KEPT_BREAK: char = '\u{2}';
/// A `\` the text is to have as it is, not escaped.
pub(super) const KEPT_BACKSLASH: char = '\u{e004}';
/// A `*` written escaped, `\*`, whose backslash is not the text's own.
pub(super) const ESCAPED_STAR: char = '\u{3}';

/// What a block element (`<p>`, `<dd>`) opening a paragraph is written as
/// before the paragraphs are read: a break, then [`BLOCK_MARK`].
pub(super) const BLOCK: &str = "\n\n\u{1}";
pub(super) const BLOCK_MARK: char = '\u{1}';
/// What marks a block element that was followed by a line break.
pub(super) const LINE_AFTER_BLOCK: char = '\u{4}';
/// What marks loose text that follows a `</p>` on the next line: jdtls
/// starts it on the line after, not after a blank one.
pub(super) const LINE_AFTER_PARAGRAPH: char = '\u{e005}';

/// `<a href="u">text</a>` as `[text](u)`; an anchor without a target
/// (`<a id="…">`) as its text.
pub(super) fn anchors(text: &str) -> String {
    let spaced = text.replace("<a\n", "<a ").replace("<A\n", "<a ");
    let mut out = String::new();
    let mut rest = spaced.as_str();
    while let Some(open) = rest.find("<a ") {
        let Some(close) = rest[open..].find('>').map(|at| open + at) else {
            break;
        };
        let Some(end) = rest[close..].find("</a>").map(|at| close + at) else {
            break;
        };
        out.push_str(&rest[..open]);
        let attributes = &rest[open + 3..close];
        let inner = &rest[close + 1..end];
        // HTML does not tell `href` from `HREF`.
        // Its value is quoted with `"` or with `'`.
        let lowered = attributes.to_ascii_lowercase();
        let href = ['"', '\'']
            .into_iter()
            .filter_map(|quote| {
                let at = lowered.find(&format!("href={quote}"))? + "href=".len() + 1;
                attributes[at..].split_once(quote).map(|(href, _)| href)
            })
            .min_by_key(|href| href.as_ptr() as usize);
        match href {
            // A link to an anchor of the same page is its text: jdtls drops it.
            Some(href) if href.starts_with('#') => out.push_str(inner),
            // A link that says where it goes is that address, as jdtls writes it.
            Some(href) if inner.trim() == href => out.push_str(&format!("<{href}>")),
            // A link's text keeps its line breaks, even in loose text.
            Some(href) => {
                // The text of a `<cite>` inside it is one line, with no space
                // at the ends of the link text, as jdtls writes it.
                let inner = with_lines_joined_in(inner.trim(), "<cite>", "</cite>");
                let inner = inner.trim();
                let inner = inner.strip_prefix("<cite> ").map_or_else(
                    || inner.to_owned(),
                    |rest| format!("<cite>{rest}"),
                );
                let inner = inner.strip_suffix(" </cite>").map_or_else(
                    || inner.clone(),
                    |rest| format!("{rest}</cite>"),
                );
                let text: Vec<&str> = inner.lines().map(str::trim).collect();
                out.push_str(&format!("[{}]({href})", text.join(&KEPT_BREAK.to_string())));
            }
            None => out.push_str(inner),
        }
        rest = &rest[end + 4..];
    }
    out.push_str(rest);
    out
}

/// A `<` inside a `{@code}` or `{@literal}`, kept from the HTML pass that
/// would read `<p>` of `{@code <p>}` as a paragraph: [`inline_tags`] writes
/// it back.
const SHIELDED_TAG_OPEN: char = '\u{e011}';

/// The spaces a `{@code  - 1}` starts with after its separator, kept from
/// the pass that joins the words of a line: [`inline_tags`] writes them back.
const SHIELDED_SPACE: char = '\u{e015}';

/// `text` with the `<` of its `{@code}` and `{@literal}` tags shielded.
pub(super) fn shielded_code_markup(text: &str) -> String {
    if !text.contains("{@code") && !text.contains("{@literal") {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = ["{@code", "{@literal"]
        .iter()
        .filter_map(|tag| rest.find(tag))
        .min()
    {
        let after = &rest[start..];
        let Some(end) = closing_brace(&after[2..]) else {
            break;
        };
        out.push_str(&rest[..start]);
        let mut tag = after[..end + 3].replace('<', &SHIELDED_TAG_OPEN.to_string());
        if let Some(code) = tag.strip_prefix("{@code  ") {
            let extra = code.len() - code.trim_start_matches(' ').len();
            let filler = SHIELDED_SPACE.to_string().repeat(extra + 1);
            tag = format!("{{@code {filler}{}", code.trim_start_matches(' '));
        }
        out.push_str(&tag);
        rest = &after[end + 3..];
    }
    out.push_str(rest);
    out
}

/// The inline tags of javadoc prose: `{@code}` and `{@literal}` as code,
/// `{@link}` as [`link_text`], `{@value}` as the constant's value linked
/// to it, the others as their text.
pub(super) fn inline_tags(text: &str, resolve: &dyn Resolve) -> String {
    let text = text.replace(SHIELDED_TAG_OPEN, "<");
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(start) = rest.find("{@") {
        out.push_str(&rest[..start]);
        let inside = &rest[start + 2..];
        // Braces nest in `{@code Map<K, V> {}}`.
        let Some(end) = closing_brace(inside) else {
            out.push_str(&rest[start..]);
            return out;
        };
        let tag = &inside[..end];
        let (name, argument) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
        // jdtls keeps the spaces a `{@code  - 1}` starts with, after the one
        // that separates it from the tag.
        let spaced = name == "code" && argument.starts_with(SHIELDED_SPACE);
        let kept = argument.replace(SHIELDED_SPACE, " ");
        let argument = if spaced {
            kept.trim_end()
        } else {
            argument.trim()
        };
        match name {
            // jdtls writes a `{@literal ->}` as `-\>`.
            "literal" if argument == "->" => out.push_str(&format!("-{KEPT_BACKSLASH}>")),
            // A `{@literal No. 1}` of plain words is the words, as jdtls writes it.
            "literal" if !argument.contains(['<', '>', '&', '*', '_', '`', '\\', '[', ']']) => {
                out.push_str(argument)
            }
            "code" | "literal" => out.push_str(&format!("`{argument}`")),
            "value" => match resolve.value(argument) {
                Some((value, at)) => out.push_str(&format!("[{value}]({at})")),
                // jdtls leaves the tag as written where it finds no constant.
                None => out.push_str(&rest[start..start + end + 3]),
            },
            // JDT does not know `{@jls}` and `{@jvms}` (JDK 20+): jdtls keeps
            // them as written.
            "jls" | "jvms" => out.push_str(&rest[start..start + end + 3]),
            "link" | "linkplain" => {
                let (target, label) = split_reference(argument);
                if let Some((page, anchor)) = target.split_once("##") {
                    // An anchor of a page, which JDT does not read: the page's
                    // name, what follows a dot in the anchor and the label run
                    // together, and a reference on the next line keeps that
                    // line's `*` ([`marked_broken_anchor_links`]).
                    if let Some(page) = page.strip_prefix(ESCAPED_STAR) {
                        out.push(ESCAPED_STAR);
                        out.push(' ');
                        out.push_str(page);
                    } else {
                        out.push_str(page);
                    }
                    out.push_str(&after_anchor(anchor, label.trim()));
                } else if name == "linkplain"
                    && resolve.link(target).is_none()
                    && !label.trim().is_empty()
                {
                    out.push_str(label.trim());
                } else {
                    // The backslashes of an array's brackets are the
                    // converter's own: the escaping after this keeps them.
                    out.push_str(
                        &link_text(target, label.trim(), resolve)
                            .replace(" \\[\\]", &format!(" {KEPT_BACKSLASH}[{KEPT_BACKSLASH}]")),
                    );
                    if text.contains(TABLE_START) {
                        out.push_str(&link_width(target, resolve));
                    }
                }
            }
            // `{@return the size}` is a sentence of its own.
            // Its own inline tags (`{@code true}`) are written as usual.
            "return" => out.push_str(&format!(
                "Returns {}.",
                inline_tags(argument, resolve).trim_end_matches('.')
            )),
            "inheritDoc" => {}
            // A snippet in a block tag: as it is, its lines run together.
            "snippet" => {
                let mut flat = String::new();
                let mut spaced = false;
                for character in tag.chars() {
                    if character.is_whitespace() {
                        spaced = true;
                    } else {
                        if spaced && !flat.is_empty() {
                            flat.push(' ');
                        }
                        spaced = false;
                        flat.push(character);
                    }
                }
                if spaced {
                    flat.push(' ');
                }
                out.push_str(&format!("{{@{flat}}}"));
            }
            "docRoot" => out.push_str(&resolve.doc_root().unwrap_or_default()),
            "index" => out.push_str(argument.split_whitespace().next().unwrap_or(argument)),
            // jdtls does not know `{@extLink}` and leaves the whole tag as it is.
            "extLink" => out.push_str(&format!("{{@{tag}}}")),
            _ => out.push_str(argument),
        }
        rest = &inside[end + 1..];
    }
    out.push_str(rest);
    out
}
