//! The HTML of a Javadoc text, written as Markdown the way the Kotlin LSP
//! writes it: headings, lists, quotes and links, and the order of the tags.

use super::java_hover::{Links, inline};

/// Text outside any tag: an underscore is escaped, `<em>` is emphasis,
/// `<code>` is code font.
pub(super) fn plain(text: &str) -> String {
    emphasis(&text.replace('_', "\\_"))
        .replace("<b>", "**")
        .replace("</b>", "**")
        .replace("<code>", "`")
        .replace("</code>", "`")
        .replace("&#92;", "\\")
}

/// `<i>` and `<em>` as Markdown emphasis.
fn emphasis(text: &str) -> String {
    text.replace("<em>", "_")
        .replace("</em>", "_")
        .replace("<i>", "_")
        .replace("</i>", "_")
}

/// `<h1>` to `<h6>` of a Javadoc text as Markdown headings.
pub(super) fn headings(text: &str) -> String {
    let mut lines: Vec<String> = Vec::new();
    for line in text.split('\n') {
        // A heading of the third level or below takes the empty line above
        // it; the ones of the first two levels keep it.
        if (3..=6).any(|level| {
            let tag = format!("<h{level}>");
            let line = line.trim();
            line.starts_with(&tag) && line != tag
        })
            && lines.len() > 1
            && lines.last().is_some_and(|last| last.is_empty())
        {
            lines.pop();
        }
        lines.push(line.to_owned());
    }
    let mut text = lines.join("\n");
    for level in 1..=6 {
        let (open, close) = (format!("<h{level}>"), format!("</h{level}>"));
        // A heading whose text starts on the next line stays HTML, with its
        // closing tag.
        let raw = format!("{open}\n");
        let mut kept = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(at) = rest.find(&raw) {
            kept.push_str(&rest[..at]);
            let end = rest[at..].find(&close).map_or(rest.len(), |end| at + end + close.len());
            kept.push_str(&rest[at..end].replace('<', "\u{1}"));
            rest = &rest[end..];
        }
        kept.push_str(rest);
        text = kept
            .replace(&open, &format!("{} ", "#".repeat(level)))
            .replace(&close, "")
            .replace('\u{1}', "<");
    }
    text
}

/// Where the first `<a` with the attribute `attribute` (`href="`) starts in
/// `text`, and how many bytes the tag takes up to the end of the attribute's
/// opening quote. The attribute may come after a line break.
pub(super) fn find_tag(text: &str, attribute: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(found) = text[from..].find("<a") {
        let at = from + found;
        let after = &text[at + 2..];
        let spaces = after.len() - after.trim_start().len();
        if spaces > 0 && after[spaces..].starts_with(attribute) {
            return Some((at, 2 + spaces + attribute.len()));
        }
        from = at + 2;
    }
    None
}

/// How many bytes the `<a id="…">…</a>` at the start of `text` takes: the
/// Kotlin LSP leaves its text as it is.
pub(super) fn named_anchor_len(text: &str, head: usize) -> Option<usize> {
    Some(text[head..].find("</a>")? + head + "</a>".len())
}

/// `<a href="target">label</a>` at the start of `text` (its tag `head` bytes
/// long) as `[label](target)`, and how many bytes it takes. A `{@docRoot}`
/// target is read as the Kotlin LSP reads it, from the file's place.
pub(super) fn anchor_at(text: &str, head: usize, link: &Links) -> Option<(String, usize)> {
    let after = &text[head..];
    let quote = after.find('"')?;
    let target = &after[..quote];
    let open_end = after.find('>')?;
    let close = after.find("</a>")?;
    if open_end > close {
        return None;
    }
    let label = &after[open_end + 1..close];
    // The Kotlin LSP links a page of a type, and cannot place any other
    // relative target: the link is empty.
    let target = if target.starts_with("{@docRoot}") {
        (link.target)(target)?
    } else if target.contains(':') {
        target.to_owned()
    } else {
        (link.relative)(target).unwrap_or_default()
    };
    let label = if label.contains("{@") {
        inline(label, link)
    } else {
        emphasis(label)
    };
    Some((format!("[{label}]({target})"), head + close + "</a>".len()))
}

/// The text of `text` before a `<blockquote>`, the quote (each line after
/// ` > `, `{@code}` in `<code>`, the HTML as it is) and the text after it.
pub(super) fn split_blockquote(text: &str) -> Option<(&str, String, &str)> {
    const OPEN: &str = "<blockquote>";
    const CLOSE: &str = "</blockquote>";
    let at = text.find(OPEN)?;
    let end = at + text[at..].find(CLOSE)?;
    let mut inner = text[at + OPEN.len()..end].to_owned();
    if only_emphasis(&inner) {
        // A quote of plain text and emphasis is Markdown: its lines lose
        // their indent, and the empty ones around it go.
        while let Some(start) = inner.find("{@code ") {
            let Some(stop) = inner[start..].find('}') else { break };
            let code = inner[start + "{@code ".len()..start + stop].to_owned();
            inner.replace_range(start..=start + stop, &format!("`{code}`"));
        }
        let lines: Vec<String> = emphasis(inner.trim())
            .split('\n')
            .map(|line| format!(" > {}", line.trim_start()))
            .collect();
        return Some((
            text[..at].trim_end_matches([' ', '\n']),
            format!("\n\n{}", lines.join("\n")),
            &text[end + CLOSE.len()..],
        ));
    }
    while let Some(start) = inner.find("{@code ") {
        let Some(stop) = inner[start..].find('}') else { break };
        let code = inner[start + "{@code ".len()..start + stop].to_owned();
        inner.replace_range(start..=start + stop, &format!("<code>{code}</code>"));
    }
    let quoted: Vec<String> = inner.split('\n').map(|line| format!(" > {line}")).collect();
    Some((
        text[..at].trim_end_matches(' '),
        quoted.join("\n"),
        &text[end + CLOSE.len()..],
    ))
}

/// Whether `text` has no tag but `<i>`, `<em>` and `{@code …}`.
fn only_emphasis(text: &str) -> bool {
    let bare = text
        .replace("<i>", "")
        .replace("</i>", "")
        .replace("<em>", "")
        .replace("</em>", "");
    !bare.contains('<') && !bare.contains("{@link")
}

/// `<ul>` and `<ol>` items of a Javadoc text as Markdown bullets: four
/// spaces deeper for each list inside another, the lines of an item below
/// its bullet, no blank line between items unless an item is a paragraph.
/// The lines inside an open `<small>` stay as they are.
pub(super) fn lists(text: &str) -> String {
    if !text.contains("<ul>") && !text.contains("<ol>") {
        return text.to_owned();
    }
    // The lists around a line: the count of an ordered one, none for a bullet one.
    let mut open: Vec<Option<usize>> = Vec::new();
    let mut lines = Vec::new();
    let mut small = 0_i32;
    let mut paragraph = false;
    for line in text.split('\n') {
        let trimmed = line.trim();
        let depth = open.len();
        if trimmed == "<ul>" {
            open.push(None);
        } else if trimmed == "<ol>" {
            open.push(Some(0));
        } else if trimmed == "</ul>" || trimmed == "</ol>" {
            open.pop();
            paragraph = false;
        } else if depth == 0 || small > 0 {
            lines.push(line.to_owned());
        } else if !trimmed.is_empty() {
            let (mut written, bullet) = match trimmed.strip_prefix("<li>") {
                Some(item) => (item.trim_start(), true),
                None => (trimmed, false),
            };
            written = written.strip_suffix("</li>").unwrap_or(written);
            let ends_paragraph = written.ends_with("</p>");
            written = written.strip_suffix("</p>").unwrap_or(written);
            if bullet {
                if paragraph {
                    lines.push(String::new());
                }
                let marker = match open.last_mut() {
                    Some(Some(count)) => {
                        *count += 1;
                        format!("{count}.")
                    }
                    _ => "-".to_owned(),
                };
                lines.push(format!("{}{marker} {written}", " ".repeat(3 + 4 * (depth - 1))));
            } else {
                lines.push(format!("{}{written}", " ".repeat(5 + 4 * (depth - 1))));
            }
            paragraph = ends_paragraph;
        }
        small += line.matches("<small>").count() as i32 - line.matches("</small>").count() as i32;
    }
    lines.join("\n")
}

/// Where a tag stands: the Kotlin LSP writes the parameters, the result and
/// the exceptions, then the other tags, the references and the authors.
pub(super) fn tag_rank(name: &str) -> u8 {
    match name {
        "param" => 0,
        "return" => 1,
        "throws" | "exception" => 2,
        "see" => 4,
        "author" => 5,
        other if has_plain_label(other) => 6,
        _ => 3,
    }
}

/// Whether the Kotlin LSP has no name for the tag and writes it as it is,
/// `**spec**`.
pub(super) fn has_plain_label(name: &str) -> bool {
    !matches!(
        name,
        "return"
            | "since"
            | "author"
            | "param"
            | "throws"
            | "exception"
            | "see"
            | "deprecated"
            | "version"
            | "apiNote"
            | "implSpec"
            | "implNote"
    )
}
