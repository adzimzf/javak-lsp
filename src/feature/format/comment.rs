use super::*;

/// A line comment with one space after `//` and between its words, cut
/// into lines that fit, each further line starting at `indent`.
pub(super) fn line_comment(source: &str, indent: &str, column: usize) -> String {
    let content = &source[2..];
    if content.starts_with('/') || content.starts_with("$NON-NLS") || content.trim().is_empty() {
        return source.trim_end().to_owned();
    }
    let words: Vec<&str> = content.split_whitespace().collect();
    // 80 columns from where the comment starts, and never past the line's
    // 120.
    let width = (COMMENT_LENGTH - 3)
        .min(LINE_LENGTH.saturating_sub(column + 3))
        .max(1);
    fill(&words, width)
        .into_iter()
        .map(|line| format!("// {line}"))
        .collect::<Vec<_>>()
        .join(&format!("\n{indent}"))
}

/// Words in lines no longer than `width`; a longer word is a line alone.
fn fill(words: &[&str], width: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in words {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// A block comment or javadoc laid out with ` * ` on each line. `indent`
/// is the indentation of the line it starts.
pub(super) fn block_comment(source: &str, indent: &str, starts_line: bool) -> String {
    let javadoc = source.starts_with("/**") && source.len() > 4;
    if source.starts_with("/*-") || source == "/**/" || source == "/***/" {
        return source.to_owned();
    }
    let open = if javadoc { "/**" } else { "/*" };
    let closing = closing_line(source);
    let inner = &source[open.len()..source.len() - closing.len()];
    if !source.contains('\n') {
        let words: Vec<&str> = inner.split_whitespace().collect();
        let one_line = if words.is_empty() {
            format!("{open} */")
        } else {
            format!("{open} {} */", words.join(" "))
        };
        if one_line.chars().count() <= COMMENT_LENGTH || !starts_line {
            return one_line;
        }
    }
    let lines = comment_lines(inner, javadoc);
    if lines.is_empty() {
        return format!("{open}\n{indent} *\n{indent} */");
    }
    let mut out = String::from(open);
    for line in lines {
        out.push('\n');
        out.push_str(indent);
        match line {
            CommentLine::Blank(true) => out.push_str(" * "),
            CommentLine::Blank(false) => out.push_str(" *"),
            CommentLine::Inserted => out.push_str(" * "),
            CommentLine::Text(text) => {
                out.push_str(" * ");
                out.push_str(&text);
            }
            // The indentation pushed above is not the line's own, but for
            // an empty line.
            CommentLine::Raw(raw) if !raw.trim().is_empty() => {
                out.truncate(out.len() - indent.len());
                out.push_str(&raw);
            }
            CommentLine::Raw(_) => {}
        }
    }
    out.push('\n');
    out.push_str(indent);
    out.push(' ');
    out.push_str(closing);
    out
}

/// How a comment laid out on several lines ends: `*/`, or the stars and
/// slash its own last line is made of (`**/`), which Eclipse keeps.
fn closing_line(source: &str) -> &str {
    let last = source.rsplit('\n').next().unwrap_or_default().trim();
    let stars = last.strip_suffix('/').unwrap_or_default();
    if source.contains('\n') && stars.len() > 1 && stars.bytes().all(|byte| byte == b'*') {
        last
    } else {
        "*/"
    }
}

enum CommentLine {
    /// A blank line the source has. `true` when it has a space after its
    /// `*`.
    Blank(bool),
    /// A blank line the formatter puts in.
    Inserted,
    Text(String),
    /// A line kept as written, without a ` * `.
    Raw(String),
}

/// The lines of a block comment's inside: words single-spaced and wrapped,
/// `<pre>` kept as it is, and for javadoc a blank line before the tags
/// and around a `<pre>`, `<p>` on a line of its own, and the descriptions
/// of `@param` and `@throws` tags lined up under each other.
fn comment_lines(inner: &str, javadoc: bool) -> Vec<CommentLine> {
    let with_raw = stripped_with_raw(inner);
    let stripped: Vec<String> = with_raw.iter().map(|(line, _)| line.clone()).collect();
    let aligned = if javadoc {
        tag_alignment(&stripped)
    } else {
        vec![0; stripped.len()]
    };
    let width = COMMENT_LENGTH - 3;
    let mut lines: Vec<CommentLine> = Vec::new();
    let mut in_pre = false;
    let mut in_tags = false;
    let mut after_pre = false;
    let mut in_code_pre = false;
    // How far a tag's description continues past the ` * `: under the
    // description's first word.
    let mut hang = 0;
    let last_is_text = |lines: &Vec<CommentLine>| {
        matches!(
            lines.last(),
            Some(CommentLine::Text(_) | CommentLine::Raw(_))
        )
    };
    for (number, line) in stripped.iter().enumerate() {
        if in_pre {
            if line.contains("</pre>") {
                in_pre = false;
                after_pre = !in_code_pre;
            }
            match &with_raw[number].1 {
                // A line of a `<pre>` written without its `*`: as it is.
                Some(raw) if javadoc => lines.push(CommentLine::Raw(raw.clone())),
                _ if line.trim().is_empty() => {
                    lines.push(CommentLine::Blank(line.as_str() == " "))
                }
                _ => lines.push(CommentLine::Text(line.trim_end().to_owned())),
            }
            continue;
        }
        let line = line.replace("<li> ", "<li>");
        let words: Vec<&str> = line.split_whitespace().collect();
        if words.is_empty() {
            // A blank line written without its `*` Eclipse lays out itself.
            let unstarred = with_raw[number].1.is_some();
            lines.push(if javadoc && unstarred {
                CommentLine::Inserted
            } else {
                CommentLine::Blank(line == " ")
            });
            after_pre = false;
            continue;
        }
        let text = words.join(" ");
        if javadoc && after_pre {
            lines.push(CommentLine::Inserted);
        }
        after_pre = false;
        let pad = " ".repeat(hang);
        if javadoc && (text.starts_with("<pre>") || text.starts_with("<code><pre>")) {
            // A `<pre>` inside `<code>` is not set apart by blank lines.
            in_code_pre = text.starts_with("<code>");
            if last_is_text(&lines) && !in_code_pre {
                lines.push(CommentLine::Inserted);
            }
            in_pre = !text.contains("</pre>");
            after_pre = !in_pre && !in_code_pre;
            lines.push(CommentLine::Text(format!("{pad}{}", line.trim())));
            continue;
        }
        if javadoc && text.starts_with('@') {
            if !in_tags && last_is_text(&lines) {
                lines.push(CommentLine::Inserted);
            }

            in_tags = true;
            let named = is_named_tag(words[0]) && words.len() > 1;
            let lead = if named { 2 } else { 1 };
            let head = words[..lead].join(" ");
            hang = aligned[number].max(head.chars().count() + 1);
            let rest = words[lead..].join(" ");
            let mut filled =
                fill_units(&pieces_of(&rest, width - hang), width - hang, width - hang);
            if filled.first().is_some_and(String::is_empty) {
                filled.remove(0);
            }
            let first = match filled.first() {
                Some(description) => format!("{head:<hang$}{description}"),
                None => head,
            };
            lines.push(CommentLine::Text(first));
            let pad = " ".repeat(hang);
            lines.extend(
                filled
                    .iter()
                    .skip(1)
                    .map(|line| CommentLine::Text(format!("{pad}{line}"))),
            );
            continue;
        }
        let available = width - hang;
        // `</p>` on a line of its own, as Eclipse puts it.
        if javadoc && text.contains("</p>") && text != "</p>" {
            let mut rest = text.as_str();
            while let Some(at) = rest.find("</p>") {
                let before = rest[..at].trim();
                if !before.is_empty() {
                    let before = before.strip_prefix("<p>").map_or(before, str::trim_start);
                    if rest[..at].trim().starts_with("<p>") {
                        lines.push(CommentLine::Text(format!("{pad}<p>")));
                    }
                    if !before.is_empty() {
                        lines.extend(
                            fill_units(&pieces_of(before, available), available, available)
                                .into_iter()
                                .map(|line| CommentLine::Text(format!("{pad}{line}"))),
                        );
                    }
                }
                lines.push(CommentLine::Text(format!("{pad}</p>")));
                rest = rest[at + 4..].trim_start();
            }
            if !rest.is_empty() {
                lines.extend(
                    fill_units(&pieces_of(rest, available), available, available)
                        .into_iter()
                        .map(|line| CommentLine::Text(format!("{pad}{line}"))),
                );
            }
            continue;
        }
        if javadoc && text.starts_with("<p>") && text.len() > 3 {
            lines.push(CommentLine::Text(format!("{pad}<p>")));
            let rest = text[3..].trim_start();
            lines.extend(
                fill_units(&pieces_of(rest, available), available, available)
                    .into_iter()
                    .map(|line| CommentLine::Text(format!("{pad}{line}"))),
            );
            continue;
        }
        lines.extend(
            fill_units(&pieces_of(&text, available), available, available)
                .into_iter()
                .map(|line| CommentLine::Text(format!("{pad}{line}"))),
        );
    }
    lines
}

/// The lines between `/*` and `*/` without their leading ` * `, and
/// without blank lines at either end.
/// [`stripped_lines`], each with the line as written where it has no
/// leading `*`: Eclipse keeps such a line of a `<pre>` as it is.
fn stripped_with_raw(inner: &str) -> Vec<(String, Option<String>)> {
    let raw: Vec<&str> = inner.split('\n').collect();
    let count = raw.len();
    let mut stripped: Vec<(String, Option<String>)> = Vec::new();
    for (index, line) in raw.iter().enumerate() {
        let trimmed = line.trim_start();
        let starred = index == 0 || trimmed.starts_with('*');
        let rest = if index == 0 {
            trimmed
        } else {
            trimmed.strip_prefix('*').unwrap_or(trimmed)
        };
        let rest = rest.strip_prefix(' ').unwrap_or(rest).trim_end();
        if index + 1 == count && rest.trim().is_empty() {
            continue;
        }
        // A blank line with a `*` keeps one space after it when the source
        // has whitespace there. Eclipse writes that space too.
        let rest = if index > 0 && starred && rest.is_empty() {
            match trimmed.strip_prefix('*') {
                Some("" | "\r") | None => "",
                Some(_) => " ",
            }
        } else {
            rest
        };
        stripped.push((
            rest.to_owned(),
            (!starred).then(|| line.trim_end_matches('\r').to_owned()),
        ));
    }
    while stripped
        .first()
        .is_some_and(|(line, _)| line.trim().is_empty())
    {
        stripped.remove(0);
    }
    // A blank last line written without its `*` stays.
    while stripped
        .last()
        .is_some_and(|(line, raw)| line.trim().is_empty() && raw.is_none())
    {
        stripped.pop();
    }
    stripped
}

/// Tags whose first word is a name the description follows.
fn is_named_tag(tag: &str) -> bool {
    matches!(tag, "@param" | "@throws" | "@exception")
}

/// For each tag line, the column its description starts at: the same for
/// all the tags of a run of `@param`s, or of `@throws`, past the longest
/// name.
fn tag_alignment(lines: &[String]) -> Vec<usize> {
    let mut aligned = vec![0; lines.len()];
    pub(super) fn group(tag: &str) -> &str {
        match tag {
            "@throws" | "@exception" => "@throws",
            other => other,
        }
    }
    let tags: Vec<(usize, Vec<&str>)> = lines
        .iter()
        .enumerate()
        .filter_map(|(number, line)| {
            let words: Vec<&str> = line.split_whitespace().collect();
            words
                .first()
                .is_some_and(|word| word.starts_with('@'))
                .then_some((number, words))
        })
        .collect();
    let mut start = 0;
    while start < tags.len() {
        let key = group(tags[start].1[0]);
        let mut end = start;
        while end < tags.len() && group(tags[end].1[0]) == key {
            end += 1;
        }
        if is_named_tag(tags[start].1[0]) {
            let column = tags[start..end]
                .iter()
                .filter(|(_, words)| words.len() > 1)
                .map(|(_, words)| words[0].chars().count() + words[1].chars().count() + 2)
                .max()
                .unwrap_or(0);
            for (number, _) in &tags[start..end] {
                aligned[*number] = column;
            }
        }
        start = end;
    }
    aligned
}

/// The pieces a comment line is filled with, each with whether a space
/// comes before it. An inline tag such as `{@link Foo bar}` or an HTML tag
/// such as `<a href="x">` is one piece with the text it touches; one too
/// long for a line is split inside its HTML tags only, at spaces, before
/// an attribute's quoted value and before an inline tag.
fn pieces_of(text: &str, width: usize) -> Vec<(String, bool)> {
    let mut units: Vec<String> = Vec::new();
    let mut open = false;
    for word in text.split_whitespace() {
        match units.last_mut() {
            Some(last) if open => {
                last.push(' ');
                last.push_str(word);
            }
            _ => units.push(word.to_owned()),
        }
        open = units.last().is_some_and(|unit| unclosed(unit));
    }
    let mut pieces = Vec::new();
    for unit in units {
        if unit.chars().count() <= width {
            pieces.push((unit, true));
            continue;
        }
        let mut first = true;
        for (part, space) in split_in_tags(&unit) {
            pieces.push((part, space || first));
            first = false;
        }
    }
    pieces
}

/// Whether a unit leaves something open that the next word belongs to:
/// an inline tag (of a `{@link}`, only up to the end of its reference, so
/// that its label may wrap), an HTML tag, or a `<code>` element.
fn unclosed(unit: &str) -> bool {
    #[derive(PartialEq)]
    enum Link {
        None,
        BeforeReference,
        Reference(i32),
        Label,
    }
    let characters: Vec<char> = unit.chars().collect();
    let starts = |at: usize, text: &str| {
        characters[at..]
            .iter()
            .copied()
            .take(text.len())
            .eq(text.chars())
    };
    let mut braces = 0;
    let mut tag = false;
    let mut code = false;
    let mut link = Link::None;
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        let next = characters.get(index + 1).copied();
        let link_tag = ["{@linkplain", "{@link"].into_iter().find(|name| {
            starts(index, name) && matches!(characters.get(index + name.len()), None | Some(' '))
        });
        if let Some(name) = link_tag.filter(|_| braces == 0) {
            braces = 1;
            link = Link::BeforeReference;
            index += name.len();
            continue;
        }
        match character {
            '{' if next == Some('@') || braces > 0 => braces += 1,
            '}' if braces > 0 => {
                braces -= 1;
                if braces == 0 {
                    link = Link::None;
                }
            }
            '<' if braces == 0
                && next.is_some_and(|next| next.is_ascii_alphabetic() || next == '/') =>
            {
                if starts(index, "<code>") {
                    code = true;
                } else if starts(index, "</code>") {
                    code = false;
                }
                tag = true;
            }
            '>' if braces == 0 => tag = false,
            _ => {}
        }
        if braces == 1 {
            link = match (link, character) {
                (Link::BeforeReference, ' ') => Link::BeforeReference,
                (Link::BeforeReference, '(') => Link::Reference(1),
                (Link::BeforeReference, _) => Link::Reference(0),
                (Link::Reference(depth), '(') => Link::Reference(depth + 1),
                (Link::Reference(depth), ')') => Link::Reference(depth - 1),
                (Link::Reference(0), ' ') => Link::Label,
                (other, _) => other,
            };
        }
        index += 1;
    }
    let reference_done = matches!(link, Link::Reference(0) | Link::Label);
    tag || code || (braces > 0 && !reference_done)
}

/// A unit cut where an HTML tag in it may break: at a space, between `=`
/// and a quoted value, and before an inline tag. Each part says whether a
/// space came before it.
fn split_in_tags(unit: &str) -> Vec<(String, bool)> {
    let characters: Vec<char> = unit.chars().collect();
    let mut parts: Vec<(String, bool)> = Vec::new();
    let mut current = String::new();
    let mut space = true;
    // A unit that closes a tag before it opens one starts inside a tag
    // the line before opened.
    let first_open = characters
        .windows(2)
        .position(|pair| pair[0] == '<' && (pair[1].is_ascii_alphabetic() || pair[1] == '/'));
    let first_close = characters.iter().position(|&character| character == '>');
    let mut tag = first_close.is_some_and(|close| first_open.is_none_or(|open| close < open));
    let mut braces = 0;
    for (index, &character) in characters.iter().enumerate() {
        let next = characters.get(index + 1).copied();
        let previous = index.checked_sub(1).map(|at| characters[at]);
        if tag && braces == 0 {
            let cut = match character {
                ' ' => Some(true),
                '"' if previous == Some('=') => Some(false),
                '{' if next == Some('@') => Some(false),
                _ => None,
            };
            if let Some(spaced) = cut {
                if !current.is_empty() {
                    parts.push((std::mem::take(&mut current), space));
                }
                space = spaced;
                if character == ' ' {
                    continue;
                }
            }
        }
        match character {
            '{' if next == Some('@') || braces > 0 => braces += 1,
            '}' if braces > 0 => braces -= 1,
            '<' if braces == 0
                && next.is_some_and(|next| next.is_ascii_alphabetic() || next == '/') =>
            {
                tag = true
            }
            '>' if braces == 0 => tag = false,
            _ => {}
        }
        current.push(character);
    }
    if !current.is_empty() {
        parts.push((current, space));
    }
    parts
}

/// Pieces in lines no longer than `first` (the first line) and `rest`;
/// a longer piece is a line alone.
fn fill_units(pieces: &[(String, bool)], first: usize, rest: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for (piece, space) in pieces {
        let width = if lines.is_empty() { first } else { rest };
        let glue = usize::from(*space && !line.is_empty());
        if !line.is_empty() && line.chars().count() + glue + piece.chars().count() > width {
            lines.push(std::mem::take(&mut line));
        } else if glue == 1 {
            line.push(' ');
        }
        line.push_str(piece);
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

/// A text block with its lines indented by `indent` past their common
/// indentation.
pub(super) fn text_block(source: &str, indent: &str, tab_size: usize) -> String {
    let lines: Vec<&str> = source.split('\n').collect();
    if lines.len() < 2 {
        return source.to_owned();
    }
    let common = lines[1..]
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| columns(&line[..line.len() - line.trim_start().len()], tab_size))
        .min()
        .unwrap_or(0);
    let mut out = String::from(lines[0]);
    for line in &lines[1..] {
        out.push('\n');
        if line.trim().is_empty() {
            continue;
        }
        let leading = &line[..line.len() - line.trim_start().len()];
        let extra = columns(leading, tab_size) - common;
        out.push_str(indent);
        out.push_str(&" ".repeat(extra));
        out.push_str(line.trim_start());
    }
    out
}

/// The columns `text` takes, a tab reaching the next tab stop.
pub(super) fn columns(text: &str, tab_size: usize) -> usize {
    let tab = tab_size.max(1);
    text.chars().fold(0, |width, character| {
        if character == '\t' {
            (width / tab + 1) * tab
        } else {
            width + 1
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blank_line_with_space_after_star_keeps_the_space() {
        // Before a tag, before text, in a `/* */` comment and in a `<pre>`.
        let javadoc = "/**\n     * Text.\n     * \n     * @param x the x\n     */";
        assert_eq!(block_comment(javadoc, "    ", false), javadoc);
        let text = "/**\n     * Text.\n     * \n     * More.\n     */";
        assert_eq!(block_comment(text, "    ", false), text);
        let plain = "/*\n     * Text.\n     * \n     * More.\n     */";
        assert_eq!(block_comment(plain, "    ", false), plain);
        let pre = "/**\n     * <pre>\n     * a\n     * \n     * b\n     * </pre>\n     */";
        assert_eq!(block_comment(pre, "    ", false), pre);
    }

    #[test]
    fn blank_star_alone_stays_alone() {
        let source = "/**\n     * Text.\n     *\n     * More.\n     */";
        assert_eq!(block_comment(source, "    ", false), source);
    }

    #[test]
    fn blank_star_with_spaces_or_tab_gets_one_space() {
        let expected = "/**\n     * Text.\n     * \n     * More.\n     */";
        let spaces = "/**\n     * Text.\n     *   \n     * More.\n     */";
        assert_eq!(block_comment(spaces, "    ", false), expected);
        let tab = "/**\n     * Text.\n     *\t\n     * More.\n     */";
        assert_eq!(block_comment(tab, "    ", false), expected);
    }
}
