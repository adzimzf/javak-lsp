use super::inline::{
    BLOCK, BLOCK_MARK, KEPT_BREAK, LINE_AFTER_BLOCK, LINE_AFTER_PARAGRAPH, LINKED_EMPHASIS, STAR,
    anchors, setext_headings, spaced_before_punctuation, with_lines_joined_in, with_lines_kept_in,
};
use super::tables::raw_table;
use super::*;

/// The few HTML tags javadoc is written with, as markdown. A `<pre>`
/// keeps its lines, fenced, and a `<blockquote>` is quoted with `> `, as
/// jdtls's converter writes them: a fence is never on a line of prose.
pub(crate) fn html_to_markdown(text: &str) -> String {
    let text = without_bogus_comments(text);
    let lowered = without_quote_of_inline(&without_attributes(&lowercase_tags(&text)));
    // jdtls writes the code of a `<code><pre>` as the `<pre>` alone.
    let lowered = lowered
        .replace("<code><pre>", "<pre>")
        .replace("</pre></code>", "</pre>");
    // jdtls writes the code of a `<code><b>` as the bold alone.
    // No space is put between it and the punctuation after it.
    let lowered = ["b", "strong"].iter().fold(lowered, |text, tag| {
        text.replace(&format!("<code><{tag}>"), &format!("<{tag}>"))
            .replace(&format!("</{tag}></code>"), "</bold-in-code>")
    });
    let text = lowered.as_str();
    const BLOCK_TAGS: [&str; 5] = [
        "<pre>",
        "</pre>",
        "<blockquote>",
        "</blockquote>",
        "<table>",
    ];
    // What a block is, as jdtls writes it, and how it follows the one before.
    enum Block {
        Text(String),
        Quoted(String, bool),
        /// The code of a `<pre>` in a `<blockquote>`, written quoted.
        QuotedCode(String, bool),
        Code(String),
        /// A table, its cells still as the text of the javadoc says them.
        Table(String),
        /// The text of a `<blockquote>` that holds only a `<pre>{@code`:
        /// it goes on the line before, as jdtls writes it.
        Joined(String),
        /// A `<pre>{@code …}` as jdtls writes it: indented lines with no
        /// fence, quoted where a `<blockquote>` holds it.
        Bare(String, bool),
        /// Text that follows a [`Block::Bare`], on the line after it.
        Following(String),
    }
    let mut blocks: Vec<Block> = Vec::new();
    let mut in_pre = false;
    let mut quoted = 0usize;
    // Whether the text before the quote ended on a blank line.
    let mut blank_before = false;
    // Whether the text before the quote ended with a `</p>`.
    let mut closed_paragraph_before = false;
    let mut rest = text;
    loop {
        let next = BLOCK_TAGS
            .iter()
            .filter_map(|tag| rest.find(tag).map(|at| (at, *tag)))
            .min();
        let (segment, tag) = match next {
            Some((at, tag)) => (&rest[..at], Some(tag)),
            None => (rest, None),
        };
        if in_pre && let Some(lines) = code_tag_lines(segment) {
            blocks.push(Block::Bare(lines.join("\n"), quoted > 0));
        } else if in_pre {
            // The links of a `<pre>` are the words they show.
            let code = preformatted(&plain_links(segment));
            if quoted > 0 {
                let lines: Vec<String> = code.split('\n').map(|line| format!("> {line}")).collect();
                blocks.push(Block::QuotedCode(
                    format!("> ```\n{}\n> ```", lines.join("\n")),
                    blank_before,
                ));
            } else if !code.is_empty() {
                blocks.push(Block::Code(format!("```\n{code}\n```")));
            }
        } else {
            if !segment.trim().is_empty() {
                blank_before = segment.trim_end_matches([' ', '\t']).ends_with("\n\n");
            }
            for paragraph in inline_html_to_markdown(segment) {
                let paragraph = if quoted > 0 {
                    paragraph.replace(LINE_AFTER_PARAGRAPH, "")
                } else {
                    paragraph
                };
                let before_code_tag = tag == Some("<pre>")
                    && quoted > 0
                    && code_tag_lines(pre_content(&rest[segment.len() + "<pre>".len()..]))
                        .is_some();
                blocks.push(if before_code_tag {
                    Block::Joined(paragraph)
                } else if matches!(blocks.last(), Some(Block::Bare(..))) {
                    Block::Following(paragraph)
                } else if quoted > 0 {
                    Block::Quoted(paragraph, closed_paragraph_before)
                } else {
                    Block::Text(paragraph)
                });
            }
        }
        let Some(tag) = tag else { break };
        if tag == "<table>" {
            let after = &rest[segment.len() + tag.len()..];
            let end = after.find("</table>").unwrap_or(after.len());
            blocks.push(Block::Table(raw_table(&after[..end], quoted > 0)));
            blank_before = true;
            rest = after.get(end + "</table>".len()..).unwrap_or_default();
            continue;
        }
        match tag {
            "<pre>" => in_pre = true,
            "</pre>" => in_pre = false,
            "<blockquote>" => {
                quoted += 1;
                closed_paragraph_before = segment.trim_end().ends_with("</p>");
            }
            _ => quoted = quoted.saturating_sub(1),
        }
        rest = &rest[segment.len() + tag.len()..];
    }
    let mut markdown = String::new();
    let mut after_quoted = false;
    let ends_with_bare_code = matches!(blocks.last(), Some(Block::Bare(_, false)));
    for block in blocks {
        let quoted_now = matches!(block, Block::Quoted(..));
        let (separator, text) = match block {
            Block::Text(text) => match text.strip_prefix(LINE_AFTER_PARAGRAPH) {
                Some(rest) => ("\n", rest.to_owned()),
                None => ("\n\n", text),
            },
            Block::Code(text) | Block::Table(text) => ("\n\n", text),
            Block::Joined(text) => (" ", text),
            Block::Following(text) => ("\n", text),
            Block::Bare(code, true) => (
                "\n",
                format!(
                    ">\n{}",
                    code.split('\n')
                        .map(|line| if line.is_empty() {
                            ">".to_owned()
                        } else {
                            format!("> {line}")
                        })
                        .collect::<Vec<_>>()
                        .join("\n")
                ),
            ),
            Block::Bare(code, false) => ("\n\n", code),
            // The paragraphs of one quote are held apart by a quoted blank
            // line; the first goes on the line after a closed paragraph.
            Block::Quoted(text, tight) => (
                if after_quoted {
                    "\n>\n"
                } else if tight {
                    "\n"
                } else {
                    "\n\n"
                },
                quoted_lines(&text),
            ),
            // The line of the text before it, then the quote.
            Block::QuotedCode(text, true) => ("\n\n", text),
            Block::QuotedCode(text, false) => ("\n", format!(">\n{text}")),
        };
        if !markdown.is_empty() {
            markdown.push_str(separator);
        }
        markdown.push_str(&text);
        after_quoted = quoted_now;
    }
    // A `</p>` of no `<p>` at the end is an empty paragraph to jdtls's
    // parser: a break of its own.
    if !markdown.is_empty() && ends_with_stray_paragraph_end(text) {
        // After the code of a `<pre>{@code` it follows on the next line.
        markdown.push_str(if ends_with_bare_code {
            "\n<br />"
        } else {
            "\n\n<br />"
        });
    }
    markdown
}

/// `text` with `> ` before each of its lines, but for a line that goes on
/// an inline tag (`{@link` and the name on the next line) the line before
/// opened: the tag is read after the quoting.
fn quoted_lines(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut depth = 0usize;
    for (at, line) in text.lines().enumerate() {
        if at > 0 {
            out.push('\n');
        }
        if depth == 0 {
            out.push_str("> ");
        }
        out.push_str(line);
        let mut characters = line.chars().peekable();
        while let Some(character) = characters.next() {
            match character {
                '{' if depth > 0 || characters.peek() == Some(&'@') => depth += 1,
                '}' if depth > 0 => depth -= 1,
                _ => {}
            }
        }
    }
    out
}

/// Whether `text` ends with a `</p>` that closes no `<p>`: a block element
/// (`<ul>`, `<pre>`…) closed the paragraph before it.
fn ends_with_stray_paragraph_end(text: &str) -> bool {
    const BLOCKS: [&str; 13] = [
        "ul",
        "ol",
        "pre",
        "table",
        "div",
        "blockquote",
        "dl",
        "hr",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
    ];
    let trimmed = text.trim_end();
    if !trimmed.ends_with("</p>") {
        return false;
    }
    let mut open = false;
    let mut stray = false;
    let mut rest = trimmed;
    while let Some(at) = rest.find('<') {
        let tag = &rest[at + 1..];
        let name_end = tag
            .find(|c: char| !c.is_ascii_alphanumeric() && c != '/')
            .unwrap_or(tag.len());
        let name = &tag[..name_end];
        stray = false;
        match name {
            "p" => open = true,
            "/p" => {
                stray = !open;
                open = false;
            }
            name if BLOCKS.contains(&name) => open = false,
            _ => {}
        }
        rest = tag;
    }
    stray
}

/// What a `<pre>` holds, up to its `</pre>`.
fn pre_content(after_pre: &str) -> &str {
    &after_pre[..after_pre.find("</pre>").unwrap_or(after_pre.len())]
}

/// The lines of a `<pre>` whose content is a `{@code` tag alone, as jdtls
/// writes them: each indented by four spaces (it reads the tag as an
/// indented code block), a blank one left bare. `None` for any other `<pre>`.
fn code_tag_lines(content: &str) -> Option<Vec<String>> {
    let tag = content.trim_start().strip_prefix("{@code")?;
    let body = tag.strip_prefix('\n')?;
    let end = closing_brace(body)?;
    // The `}` closes the tag at depth one: the body is up to it.
    if !body[end + 1..].trim().is_empty() {
        return None;
    }
    let code = decode_entities(&body[..end]);
    // A space between `<pre>` and the tag (`<pre> {@code`) leaves one blank
    // line before the code, where `<pre>{@code` leaves two (jdtls).
    let spaced = content.starts_with(char::is_whitespace);
    Some(
        (!spaced)
            .then(String::new)
            .into_iter()
            .chain(code.split('\n').map(|line| match line {
                "" => String::new(),
                // Blank but for spaces: one space is left after the indent.
                line if line.trim().is_empty() => "     ".to_owned(),
                line => format!("    {line}"),
            }))
            .collect(),
    )
}

/// `text` without what an HTML parser takes for a bogus comment and drops:
/// a `<?` up to the `>` after it (`Class<?>` is `Class`, as jsoup reads it
/// for jdtls). The `<` of code is shielded before ([`shielded_code_markup`]).
fn without_bogus_comments(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains("<?") {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<?") {
        out.push_str(&rest[..start]);
        match rest[start..].find('>') {
            Some(end) => rest = &rest[start + end + 1..],
            None => {
                rest = "";
                break;
            }
        }
    }
    out.push_str(rest);
    std::borrow::Cow::Owned(out)
}

/// The HTML elements javadoc is written with.
const HTML_TAGS: &[&str] = &[
    "a",
    "b",
    "i",
    "p",
    "br",
    "em",
    "tt",
    "ul",
    "ol",
    "li",
    "dl",
    "dt",
    "dd",
    "pre",
    "code",
    "dfn",
    "strong",
    "blockquote",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "table",
    "tr",
    "td",
    "th",
    "hr",
    "sub",
    "sup",
    "span",
    "div",
    "small",
    "var",
    "kbd",
    "samp",
    "cite",
];

/// What marks a heading that two blank lines came before.
pub(super) const MORE_SPACE: char = '\u{e009}';

/// `text` without an empty anchor (`<a id="x"></a>`) that ends it.
fn without_empty_anchor(text: &str) -> &str {
    let trimmed = text.trim_end();
    if let Some(open) = trimmed
        .strip_suffix("</a>")
        .and_then(|rest| rest.rfind("<a ").map(|at| (rest, at)))
    {
        let (rest, at) = open;
        if rest[at..].ends_with('>') && !rest[at..].contains("href") {
            return &text[..at];
        }
    }
    text
}

/// `text` with a [`MORE_SPACE`] in the first and second level headings
/// that follow two blank lines.
fn marked_headings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = ["<h1>", "<h2>"]
        .iter()
        .filter_map(|tag| rest.find(tag))
        .min()
    {
        out.push_str(&rest[..at]);
        // An empty anchor (`<a id="direct"></a>`) is no text: the blank lines
        // before it count as the heading's.
        let anchorless = without_empty_anchor(&out);
        let before = anchorless.trim_end_matches([' ', '\t', '\r']);
        let two_blank_lines = before.ends_with("\n\n\n") || {
            // Lines that hold only spaces are blank too.
            let tail: String = anchorless
                .chars()
                .rev()
                .take_while(|c| c.is_whitespace())
                .collect();
            tail.matches('\n').count() >= 3
        };
        // The blank lines after a list are the list's own.
        // So are those after a `</p>`.
        let after_list = ["</ul>", "</ol>", "</p>"]
            .iter()
            .any(|tag| out.trim_end().ends_with(tag));
        out.push_str(&rest[at..at + 4]);
        if two_blank_lines && !after_list {
            out.push(MORE_SPACE);
        }
        rest = &rest[at + 4..];
    }
    out.push_str(rest);
    out
}

/// The spaces of a `<br>`: two, or three where a space came before it.
const HARD_BREAK: char = '\u{e007}';
const HARD_BREAK_AFTER_SPACE: char = '\u{e008}';

/// A blank line a paragraph's text goes on after is kept, in a paragraph a
/// block element opened: jdtls leaves it in. Any other blank line is none.
const KEPT_BLANK: char = '\u{e006}';

/// Whether the line is an anchor with no text and no target (`<a id="x"></a>`).
fn is_empty_anchor(line: &str) -> bool {
    let line = line.trim();
    line.starts_with("<a ")
        && line.ends_with("</a>")
        && !line.contains("href")
        && line.matches('<').count() == 2
}

/// What marks that a kept blank line was followed by an empty anchor.
const BLANK_BEFORE_ANCHOR: char = '\u{e021}';

/// `text` without its blank lines, but for [`KEPT_BLANK`]s.
fn without_blank_lines(text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept: Vec<String> = Vec::new();
    for (at, line) in lines.iter().enumerate() {
        if !line.trim().is_empty() {
            kept.push((*line).to_owned());
            continue;
        }
        // The rest of a run of blank lines is the first one's.
        if at > 0 && lines[at - 1].trim().is_empty() {
            continue;
        }
        let before = kept.last().map(|line| line.trim_end());
        let run = lines[at..]
            .iter()
            .take_while(|line| line.trim().is_empty())
            .count();
        let after = lines[at + run..].first().map(|line| line.trim_start());
        // An empty anchor is text, but for one a heading follows.
        let is_anchor_before_text = after.is_some_and(is_empty_anchor)
            && !lines
                .get(at + run + 1)
                .is_some_and(|next| next.trim_start().starts_with("<h"));
        let text_both_sides = before
            .is_some_and(|line| !line.ends_with('>') && line != KEPT_BLANK.to_string())
            && after.is_some_and(|line| !line.starts_with('<') || is_anchor_before_text);
        if text_both_sides {
            // jdtls keeps half of a longer run (rounded up).
            for _ in 0..run.div_ceil(2) {
                kept.push(KEPT_BLANK.to_string());
            }
            // jdtls keeps the line break after text and its blank line where
            // an empty anchor follows, as the anchor were text.
            if is_anchor_before_text {
                kept.push(BLANK_BEFORE_ANCHOR.to_string());
            }
        }
    }
    kept.join("\n")
}

/// `</p>`, a line break (or none) and then text that is no tag: the text is
/// marked to start on the next line.
fn text_after_paragraph_end(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("</p>") {
        out.push_str(&rest[..at]);
        let line_break = rest[at + "</p>".len()..].starts_with('\n');
        let after = &rest[at + "</p>".len() + usize::from(line_break)..];
        let closing_at = out.len();
        out.push_str("</p>");
        let next = after.trim_start_matches([' ', '\t']);
        let after_snippet = out[..closing_at].ends_with(SNIPPET_CLOSE);
        // Text on the same line as the `</p>` counts only when it touches it.
        let touching = line_break || after.chars().next().is_some_and(|c| !c.is_whitespace());
        let loose = touching
            && !after_snippet
            && next
                .chars()
                .next()
                .is_some_and(|character| !matches!(character, '<' | '\n'));
        if loose {
            out.push_str("\n\n");
            out.push(LINE_AFTER_PARAGRAPH);
        } else if line_break {
            out.push('\n');
        }
        rest = after;
    }
    out.push_str(rest);
    out
}

/// A `<blockquote>` with no `<pre>` in it quotes nothing for jdtls when its
/// text starts on the line of the tag: it goes on as the text before it. One
/// whose text starts on the next line (the JDK's `Buffer`) is quoted.
fn without_quote_of_inline(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("<blockquote>") {
        let after = &rest[open + "<blockquote>".len()..];
        let Some(close) = after.find("</blockquote>") else {
            break;
        };
        out.push_str(&rest[..open]);
        let inner = &after[..close];
        let block_layout = inner.trim_start_matches([' ', '\t']).starts_with('\n');
        if block_layout
            || inner.contains("<pre>")
            || inner.contains("<table>")
            || inner.contains("<blockquote>")
        {
            out.push_str("<blockquote>");
            out.push_str(inner);
            out.push_str("</blockquote>");
        } else {
            out.push_str(inner);
        }
        rest = &after[close + "</blockquote>".len()..];
    }
    out.push_str(rest);
    out
}

/// The tags of text that jdtls reads without what they carry:
/// `<p id="x">` is `<p>` and `<pre class="code">` is `<pre>`.
fn without_attributes(text: &str) -> String {
    const PLAIN: &[&str] = &[
        "p",
        "pre",
        "code",
        "tt",
        "i",
        "b",
        "em",
        "strong",
        "ul",
        "ol",
        "li",
        "dl",
        "dt",
        "dd",
        "blockquote",
        "h1",
        "h2",
        "h3",
        "h4",
        "h5",
        "h6",
        "table",
        "thead",
        "tbody",
        "caption",
    ];
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    'scan: while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        for name in PLAIN {
            let tag = &rest[1..];
            if tag.starts_with(name)
                && tag[name.len()..].starts_with(|character: char| character.is_ascii_whitespace())
                && let Some(close) = rest.find('>')
            {
                out.push('<');
                out.push_str(name);
                out.push('>');
                rest = &rest[close + 1..];
                continue 'scan;
            }
        }
        out.push('<');
        rest = &rest[1..];
    }
    out.push_str(rest);
    out
}

/// `text` with each HTML tag's name in lower case (`<PRE>` is `<pre>`):
/// HTML does not tell them apart, and older javadoc writes them in capitals.
fn lowercase_tags(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('<') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let slash = usize::from(after.starts_with('/'));
        let name_length = after[slash..]
            .find(|character: char| !character.is_ascii_alphanumeric())
            .unwrap_or(after.len() - slash);
        out.push('<');
        out.push_str(&after[..slash]);
        // `<E>` is a type's name, not an element's.
        let name = &after[slash..slash + name_length];
        if HTML_TAGS.contains(&name.to_ascii_lowercase().as_str()) {
            out.push_str(&name.to_ascii_lowercase());
        } else {
            out.push_str(name);
        }
        rest = &after[slash + name_length..];
    }
    out.push_str(rest);
    out
}

/// The lines of a `<pre>` block as written, but for the line break after
/// the tag.
/// `{@link #compile compile}` as `compile`, `{@link Matcher}` as `Matcher`:
/// what a `<pre>` shows of a link.
fn plain_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{@link") {
        out.push_str(&rest[..start]);
        let inside = &rest[start + "{@link".len()..];
        let Some(end) = inside.find('}') else { break };
        let body = inside[..end].trim_start_matches("plain").trim();
        let shown = match body.split_once(char::is_whitespace) {
            Some((_, label)) => label.trim(),
            None => body.trim_start_matches('#'),
        };
        out.push_str(shown);
        rest = &inside[end + 1..];
    }
    out.push_str(rest);
    out
}

fn preformatted(text: &str) -> String {
    let text = text.strip_prefix('\n').unwrap_or(text);
    if text.trim().is_empty() {
        return String::new();
    }
    decode_entities(text)
}

pub(super) fn decode_entities(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&nbsp;", " ")
        .replace("&mdash;", "\u{2014}")
        .replace("&ndash;", "\u{2013}")
        .replace("&quot;", "\"")
        .replace("&amp;", "&")
        .pipe_numeric_entities()
}

trait NumericEntities {
    fn pipe_numeric_entities(self) -> String;
}

impl NumericEntities for String {
    /// `&#64;` and `&#x40;` are the character they number.
    fn pipe_numeric_entities(self) -> String {
        let mut out = String::with_capacity(self.len());
        let mut rest = self.as_str();
        while let Some(at) = rest.find("&#") {
            out.push_str(&rest[..at]);
            let after = &rest[at + 2..];
            let decoded = after.split_once(';').and_then(|(number, tail)| {
                let value = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => number.parse::<u32>().ok(),
                }?;
                Some((char::from_u32(value)?, tail))
            });
            match decoded {
                Some((character, tail)) => {
                    out.push(character);
                    rest = tail;
                }
                None => {
                    out.push_str("&#");
                    rest = after;
                }
            }
        }
        out.push_str(rest);
        out
    }
}

/// Prose with its inline HTML as markdown, one string a paragraph, its
/// lines as written.
pub(super) fn inline_html_to_markdown(text: &str) -> Vec<String> {
    // A blank line is no break in HTML: only an element starts a paragraph.
    let text = without_blank_lines(&marked_headings(text));
    // An `<i>` that ends with an anchor (`<i><a href="#views">view
    // buffers</a></i>,`) gets no space before the punctuation after it, as
    // jdtls writes it: its mark is dropped below.
    let mut out = anchors(&text.replace("</a></i>", &format!("</a>{LINKED_EMPHASIS}</i>")));
    // jdtls underlines a first and a second level heading, the others it
    // marks with `#`s.
    out = setext_headings(&out);
    for level in 3..=6 {
        out = out
            .replace(
                &format!("<h{level}>"),
                &format!("\n\n{} ", "#".repeat(level)),
            )
            .replace(&format!("</h{level}>"), "\n\n");
    }
    // A list item that opens a paragraph is a loose item: jdtls writes it
    // with its lines kept and indented, a blank line between the items.
    out = out.replace("<li><p>", &format!("{BLOCK}{STAR} "));
    // A paragraph a block element opens keeps its lines; loose text (before
    // the first `<p>`, after a `</pre>`) has them joined, as jdtls's
    // converter joins them.
    // A `<p>` alone on its line keeps the line break after it: a blank line
    // more than one that starts on text.
    out = out.replace("<p>\n", &format!("{BLOCK}{LINE_AFTER_BLOCK}"));
    out = text_after_paragraph_end(&out);
    // A `<br>` is a hard break jdtls writes as two spaces and a line break,
    // the space before it kept.
    for tag in ["<br>", "<br/>", "<br />"] {
        out = out
            .replace(&format!(" {tag}"), &format!("{HARD_BREAK_AFTER_SPACE}\n"))
            .replace(tag, &format!("{HARD_BREAK}\n"));
    }
    // The text of an element jdtls's converter does not know, or unwraps,
    // has its line breaks joined, as the text before the first `<p>` has.
    out = with_lines_joined_in(&out, "<cite>", "</cite>");
    out = with_lines_joined_in(&out, "<small>", "</small>");
    // The line break inside an emphasis stays, as jdtls's converter keeps it.
    out = with_lines_kept_in(&out, "<i>", "</i>");
    out = with_lines_kept_in(&out, "<em>", "</em>");
    // jdtls's converter trims the text of a bold: no space or line break
    // comes before its closing tag.
    // The line breaks inside it stay.
    for (open, close) in [("<b>", "</b>"), ("<strong>", "</strong>")] {
        out = without_space_before(&out, close);
        out = with_lines_kept_in(&out, open, close);
    }
    for (tag, replacement) in [
        ("<p>", BLOCK),
        ("</p>", "\n\n"),
        ("<code>", "`"),
        ("</code>", "`"),
        ("<small>", ""),
        ("</small>", ""),
        // jdtls writes what a citation says, with no mark around it.
        ("<cite>", ""),
        ("</cite>", ""),
        ("<tt>", "`"),
        ("</tt>", "`"),
        ("<b>", "\u{e002}\u{e002}"),
        ("</b>", "\u{e002}\u{e002}\u{e000}"),
        ("</bold-in-code>", "\u{e002}\u{e002}"),
        ("<strong>", "\u{e002}\u{e002}"),
        ("</strong>", "\u{e002}\u{e002}\u{e000}"),
        ("<i>", "\u{e002}"),
        ("</i>", "\u{e002}\u{e001}"),
        ("<em>", "\u{e002}"),
        ("</em>", "\u{e002}\u{e000}"),
        ("<dfn>", "_"),
        ("</dfn>", "_"),
        ("<ul>", "\n"),
        ("</ul>", "\n\n"),
        ("<li>", "\n\u{e002} "),
        ("</li>", ""),
        ("<dl>", "\n\n"),
        ("</dl>", "\n\n"),
        ("<dt>", BLOCK),
        ("</dt>", "\n\n"),
        ("<dd>", BLOCK),
        ("</dd>", "\n\n"),
    ] {
        out = out.replace(tag, replacement);
    }
    let out = out.replace(&format!("{LINKED_EMPHASIS}\u{e002}\u{e001}"), "\u{e002}");
    let out = spaced_before_punctuation(&decode_entities(&out));
    let mut paragraphs = Vec::new();
    let mut opened = false;
    let mut after_hard_break = false;
    for paragraph in out.split("\n\n") {
        let (block, paragraph) = match paragraph.trim_start().strip_prefix(BLOCK_MARK) {
            Some(rest) => (true, rest),
            None => (false, paragraph),
        };
        let (follows_line, paragraph) =
            match paragraph.trim_start().strip_prefix(LINE_AFTER_PARAGRAPH) {
                Some(rest) => (true, rest),
                None => (false, paragraph),
            };
        let (spaced, paragraph) = match paragraph.strip_prefix(LINE_AFTER_BLOCK) {
            Some(rest) => (true, rest),
            None => (false, paragraph),
        };
        // A block element's paragraph ends where the next starts; a hard
        // break does not end it.
        let block = block || (opened && paragraph.trim().is_empty()) || after_hard_break;
        after_hard_break = paragraph
            .trim_end()
            .ends_with([HARD_BREAK, HARD_BREAK_AFTER_SPACE]);
        let lines: Vec<String> = paragraph
            .lines()
            .map(|line| {
                line.replace(BLOCK_MARK, "")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .filter(|line| {
                !line.is_empty()
                    && (block
                        || (*line != KEPT_BLANK.to_string()
                            && *line != BLANK_BEFORE_ANCHOR.to_string()))
            })
            .collect();
        if lines.is_empty() {
            opened = block;
            continue;
        }
        opened = false;
        let mut joined = String::new();
        let loose_item = block && lines[0].starts_with(&format!("{STAR} "));
        let heading = lines.len() == 2
            && lines[1].len() >= 3
            && (lines[1].chars().all(|c| c == '-') || lines[1].chars().all(|c| c == '='));
        let mut anchor_follows = false;
        for line in lines {
            if line == BLANK_BEFORE_ANCHOR.to_string() {
                anchor_follows = joined.ends_with('\n');
                continue;
            }
            if line == KEPT_BLANK.to_string() {
                if !joined.is_empty() {
                    joined.push('\n');
                }
                continue;
            }
            if !joined.is_empty() {
                let underline = line.len() >= 3
                    && (line.chars().all(|c| c == '-') || line.chars().all(|c| c == '='));
                let starts_item =
                    line.starts_with(&format!("{STAR} ")) || line.starts_with('#') || underline;
                let hard = joined.ends_with([HARD_BREAK, HARD_BREAK_AFTER_SPACE]);
                joined.push(if block || starts_item || hard {
                    '\n'
                } else {
                    ' '
                });
                if loose_item && !starts_item {
                    joined.push_str("  ");
                }
            }
            joined.push_str(&line);
        }
        let joined = joined.replace(KEPT_BREAK, "\n");
        let mut joined = joined.trim_end_matches('\n').to_owned();
        if anchor_follows {
            joined.push('\n');
        }
        let joined = joined
            .replace(HARD_BREAK_AFTER_SPACE, "   ")
            .replace(HARD_BREAK, "  ");
        // A heading after two blank lines has a blank line more.
        let spaced = spaced || (heading && joined.starts_with(MORE_SPACE));
        let joined = joined.trim_start_matches(MORE_SPACE).to_owned();
        let joined = if follows_line {
            format!("{LINE_AFTER_PARAGRAPH}{joined}")
        } else {
            joined
        };
        paragraphs.push(if spaced {
            format!("\n{joined}")
        } else {
            joined
        });
    }
    paragraphs
}

/// `text` with the white space before each `tag` taken out.
fn without_space_before(text: &str, tag: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(tag) {
        out.push_str(rest[..at].trim_end());
        out.push_str(tag);
        rest = &rest[at + tag.len()..];
    }
    out.push_str(rest);
    out
}
