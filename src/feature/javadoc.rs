//! Javadoc as Markdown, the way jdtls renders it for a hover or a
//! completion item: the text with its `*` margins gone and its HTML as
//! Markdown (line breaks kept, as jdtls's converter keeps them), inline
//! tags as code, links or plain text, and the block tags (`@param`,
//! `@return`, …) as lists under a heading each.
//!
//! A `{@link}` is a link only where its target exists, and a `{@value}`
//! shows the constant's value: what the code says is asked of a
//! [`Resolve`].

/// What rendering asks of the code around a comment.
pub trait Resolve {
    /// Where a `{@link}` or `@see` target (`#area()`, `Shape#area`,
    /// `String`) is declared, as a link target; `None` where nothing is.
    fn link(&self, target: &str) -> Option<String>;
    /// The value of the constant a `{@value}` names, as written, and
    /// where it is declared.
    fn value(&self, target: &str) -> Option<(String, String)>;
    /// What `{@docRoot}` stands for: where the API documentation of the
    /// JDK a comment is of is published.
    fn doc_root(&self) -> Option<String> {
        None
    }
    /// How long jdtls's own link to `target` is, where it may differ from
    /// [`Self::link`]'s: jdtls measures a table's columns with its links
    /// as it writes them ([`laid_out_tables`]).
    fn link_length(&self, _target: &str) -> Option<usize> {
        None
    }
}

/// Renders without the code: no link resolves, no value is known.
pub struct Unresolved;

impl Resolve for Unresolved {
    fn link(&self, _target: &str) -> Option<String> {
        None
    }

    fn value(&self, _target: &str) -> Option<(String, String)> {
        None
    }
}

/// A javadoc comment as markdown, as jdtls's hover renders one; `overriding`
/// is what it says under the description of the method it overrides.
pub fn javadoc_markdown(comment: &str, resolve: &dyn Resolve, overriding: Option<&str>) -> String {
    javadoc_markdown_of_method(comment, resolve, overriding, &[], &[], &[], true)
}

/// [`javadoc_markdown`] of a method, `type_parameters`, `parameters` and
/// `thrown` being what its signature declares: jdtls lists those the
/// comment says nothing of too, under their headings, with nothing after
/// the name. `snippet_tags`: whether the comment is read at a Java level
/// that knows `{@snippet}`; below it a snippet is text, and every
/// `@throws` after one has no name ([`without_throws_names_after_snippet`]).
pub fn javadoc_markdown_of_method(
    comment: &str,
    resolve: &dyn Resolve,
    overriding: Option<&str>,
    type_parameters: &[String],
    parameters: &[String],
    thrown: &[String],
    snippet_tags: bool,
) -> String {
    let (description, mut tags) = javadoc_parts(comment);
    if !snippet_tags {
        without_throws_names_after_snippet(&description, &mut tags);
    }
    complete_with_signature(&mut tags, parameters, thrown);
    complete_with_type_parameters(&mut tags, type_parameters);
    // A `@deprecated` note comes first, before the description.
    let deprecated: Vec<String> = tags
        .iter()
        .filter(|(name, _)| name == "deprecated")
        .map(|(_, text)| {
            format!(
                "**Deprecated.** *{}*",
                description_prose(&format!("<p>{text}"), resolve, snippet_tags)
            )
        })
        .collect();
    tags.retain(|(name, _)| name != "deprecated");
    // Behind the note the description is a paragraph of its own, its lines kept.
    let description = if deprecated.is_empty() || description.trim().is_empty() {
        description_prose(&description, resolve, snippet_tags)
    } else {
        description_prose(&format!("<p>{description}"), resolve, snippet_tags)
    };
    let markdown = with_overriding(description, overriding);
    let rest = javadoc_with_tags(markdown, &tags, resolve);
    let mut parts = deprecated;
    if !rest.is_empty() {
        parts.push(rest);
    }
    finished(parts.join("\n\n"))
}

/// What the `tag` (`param`, `throws`, `return`) of `name` says in `comment`:
/// its text after the name.
pub fn tag_text(comment: &str, tag: &str, name: &str) -> Option<String> {
    let (_, tags) = javadoc_parts(comment);
    tags.into_iter().find_map(|(found, text)| {
        let same = found == tag || (tag == "throws" && found == "exception");
        if !same {
            return None;
        }
        if tag == "return" {
            return Some(text);
        }
        let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((&text, ""));
        let first = first.rsplit('.').next().unwrap_or(first);
        (first == name.rsplit('.').next().unwrap_or(name)).then(|| rest.trim().to_owned())
    })
}

/// `comment` with a `@param <T>` for each of `type_parameters` it says
/// nothing of, as what `inherited` (given the name, `<T>`) says of it: jdtls
/// takes a type parameter's text from the method it overrides. `None` where
/// nothing is added.
pub fn with_inherited_type_parameters(
    comment: &str,
    type_parameters: &[String],
    inherited: &dyn Fn(&str) -> Option<String>,
) -> Option<String> {
    let (_, tags) = javadoc_parts(comment);
    // jdtls lists the type parameters only where it lists tags at all.
    if type_parameters.is_empty() || !tags.iter().any(|(tag, _)| tag != "deprecated") {
        return None;
    }
    let mut added = String::new();
    for name in type_parameters {
        let written = format!("<{name}>");
        let documented = tags.iter().any(|(tag, text)| {
            tag == "param" && text.split_whitespace().next() == Some(written.as_str())
        });
        if documented {
            continue;
        }
        if let Some(text) = inherited(&written) {
            added.push_str(&format!("\n * @param {written} {text}"));
        }
    }
    if added.is_empty() {
        return None;
    }
    let end = comment.rfind("*/")?;
    Some(format!(
        "{}{added}\n {}",
        comment[..end].trim_end(),
        &comment[end..]
    ))
}

/// `comment` with the `{@inheritDoc}` that is all a `@param`, `@throws` or
/// `@return` says replaced by what `inherited` (given the tag and the name
/// it documents) has; `None` where there is none.
pub fn with_inherited_tags(
    comment: &str,
    inherited: &dyn Fn(&str, &str) -> Option<String>,
) -> Option<String> {
    const INHERIT: &str = "{@inheritDoc}";
    if !comment.contains(INHERIT) {
        return None;
    }
    let mut changed = false;
    let lines: Vec<String> = comment
        .lines()
        .map(|line| {
            let body = line.trim_start().trim_start_matches('*').trim();
            let Some(rest) = body.strip_prefix('@') else {
                return line.to_owned();
            };
            let mut words = rest.split_whitespace();
            let tag = words.next().unwrap_or_default();
            let (name, last) = match tag {
                "return" => ("", words.next()),
                "param" | "throws" | "exception" => {
                    let name = words.next().unwrap_or_default();
                    (name, words.next())
                }
                _ => return line.to_owned(),
            };
            if last != Some(INHERIT) || words.next().is_some() {
                return line.to_owned();
            }
            match inherited(if tag == "exception" { "throws" } else { tag }, name) {
                Some(text) => {
                    changed = true;
                    let at = line.rfind(INHERIT).unwrap_or(line.len());
                    format!("{}{}", &line[..at], text.replace('\n', "\n * "))
                }
                None => line.to_owned(),
            }
        })
        .collect();
    changed.then(|| lines.join("\n"))
}

/// `tags` with a `@param` for each of `parameters` (in their order) and a
/// `@throws` for each of `thrown` they have none of.
fn complete_with_signature(
    tags: &mut Vec<(String, String)>,
    parameters: &[String],
    thrown: &[String],
) {
    if parameters.is_empty() && thrown.is_empty() {
        return;
    }
    let first = |text: &str| {
        text.split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned()
    };
    let mut ordered: Vec<(String, String)> = Vec::new();
    for name in parameters {
        match tags
            .iter()
            .find(|(tag, text)| tag == "param" && first(text) == *name)
        {
            Some(found) => ordered.push(found.clone()),
            None => ordered.push(("param".to_owned(), name.clone())),
        }
    }
    // What documents a type parameter, or a name the signature lacks, stays.
    let mut others: Vec<(String, String)> = tags
        .iter()
        .filter(|(tag, text)| tag == "param" && !parameters.contains(&first(text)))
        .cloned()
        .collect();
    others.append(&mut ordered);
    let mut result: Vec<(String, String)> = tags
        .iter()
        .filter(|(tag, _)| tag != "param")
        .cloned()
        .collect();
    result.extend(others);
    for name in thrown {
        let simple = name.rsplit('.').next().unwrap_or(name);
        let documented = result.iter().any(|(tag, text)| {
            matches!(tag.as_str(), "throws" | "exception")
                && first(text).rsplit('.').next() == Some(simple)
        });
        if !documented {
            result.push(("throws".to_owned(), name.clone()));
        }
    }
    *tags = result;
}

/// The block tags the Javadoc tool itself defines.
const STANDARD_TAGS: [&str; 12] = [
    "return",
    "param",
    "throws",
    "exception",
    "see",
    "since",
    "author",
    "version",
    "deprecated",
    "serial",
    "serialData",
    "serialField",
];

/// The mark of a `@throws` whose exception JDT did not read as a name.
const NAMELESS: char = '\u{e013}';

/// Below Java 18 JDT's Javadoc parser fails on a `{@snippet` and leaves its
/// scanner reading white space as tokens, so the name of every `@throws`
/// (`@exception`) after it is not read: the tag is text, which jdtls shows
/// unlinked, and it documents no exception the signature declares.
fn without_throws_names_after_snippet(description: &str, tags: &mut [(String, String)]) {
    let mut after_snippet = description.contains("{@snippet");
    for (name, text) in tags.iter_mut() {
        if after_snippet && matches!(name.as_str(), "throws" | "exception") {
            text.insert(0, NAMELESS);
        }
        after_snippet = after_snippet || text.contains("{@snippet");
    }
}

/// `tags` with a `@param <T>` for each of `type_parameters` they have none
/// of, after those they have. jdtls lists a method's type parameters only
/// where it lists its tags at all: they alone do not make it do so.
fn complete_with_type_parameters(tags: &mut Vec<(String, String)>, type_parameters: &[String]) {
    if !tags.iter().any(|(tag, _)| tag != "deprecated") {
        return;
    }
    for name in type_parameters {
        let written = format!("<{name}>");
        let documented = tags.iter().any(|(tag, text)| {
            tag == "param" && text.split_whitespace().next() == Some(written.as_str())
        });
        if !documented {
            tags.push(("param".to_owned(), written));
        }
    }
}

/// `description` followed, on a line of its own, by `overriding`.
fn with_overriding(description: String, overriding: Option<&str>) -> String {
    match overriding {
        Some(line) if description.is_empty() => line.to_owned(),
        Some(line) => format!("{description}  \n{line}"),
        None => description,
    }
}

/// A Javadoc comment as a completion item's documentation shows it, as
/// jdtls's: a `@deprecated` note first, then the description and the
/// other tags as the hover lists them.
pub fn javadoc_summary(comment: &str, resolve: &dyn Resolve, snippet_tags: bool) -> String {
    let (description, mut tags) = javadoc_parts(comment);
    if !snippet_tags {
        without_throws_names_after_snippet(&description, &mut tags);
    }
    let mut parts: Vec<String> = tags
        .iter()
        .filter(|(name, _)| name == "deprecated")
        // Its lines kept, as jdtls keeps them there.
        .map(|(_, text)| {
            format!(
                "**Deprecated.** *{}*",
                prose(&format!("<p>{text}"), resolve)
            )
        })
        .collect();
    let others: Vec<(String, String)> = tags
        .into_iter()
        .filter(|(name, _)| name != "deprecated")
        .collect();
    let rest = javadoc_with_tags(
        description_prose(&description, resolve, snippet_tags),
        &others,
        resolve,
    );
    if !rest.is_empty() {
        parts.push(rest);
    }
    finished(parts.join("\n\n"))
}

/// What jdtls shows of a method with no Javadoc of its own, of the comment
/// of the method it overrides: the description, what is said of each of
/// `parameters` (a list of its own, the lists apart) and, where the method
/// returns something, the heading of its `@return` and nothing under it.
pub fn javadoc_inherited(
    comment: &str,
    resolve: &dyn Resolve,
    overriding: Option<&str>,
    parameters: &[(String, String)],
    thrown: &[String],
    returns: bool,
) -> String {
    let (description, tags) = javadoc_parts(comment);
    let markdown = with_overriding(prose(&description, resolve), overriding);
    // The method's own names, what the overridden one says of the name at
    // the same place.
    let entries: Vec<String> = parameters
        .iter()
        .map(|(name, overridden_name)| {
            let documented = tags
                .iter()
                .filter(|(tag, _)| tag == "param")
                .find_map(|(_, text)| {
                    let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
                    (first == overridden_name).then_some(rest)
                });
            match documented
                .map(|text| prose(text, resolve))
                .filter(|text| !text.is_empty())
            {
                Some(text) => format!("**{name}** {text}"),
                None => format!("**{name}**"),
            }
        })
        .collect();
    let mut lists: Vec<String> = Vec::new();
    if !entries.is_empty() {
        lists.push(format!(
            "* **Parameters:**\n  * {}",
            entries.join("\n\n  <!-- -->\n\n  * ")
        ));
    }
    if returns {
        lists.push("* **Returns:**".to_owned());
    }
    if !thrown.is_empty() {
        let items: Vec<String> = thrown
            .iter()
            .map(|name| {
                let said = tags
                    .iter()
                    .filter(|(tag, _)| tag == "throws" || tag == "exception")
                    .find_map(|(_, text)| {
                        let (first, rest) =
                            text.split_once(char::is_whitespace).unwrap_or((text, ""));
                        (first == name).then_some(rest)
                    })
                    .map(|text| prose(text, resolve))
                    .filter(|text| !text.is_empty());
                let shown = match resolve.link(name) {
                    Some(at) => format!("[{name}]({at})"),
                    None => format!("**{name}**"),
                };
                match said {
                    Some(text) => format!("{shown} - {text}"),
                    None => shown,
                }
            })
            .collect();
        lists.push(format!("* **Throws:**\n  * {}", items.join("\n  * ")));
    }
    let lists = lists.join("\n");
    finished(match (markdown.is_empty(), lists.is_empty()) {
        (_, true) => markdown,
        (true, false) => lists,
        (false, false) => format!("{markdown}\n\n{lists}"),
    })
}

/// Javadoc prose as Markdown: `{@snippet}`s as code, the HTML, then the
/// inline tags.
fn prose(text: &str, resolve: &dyn Resolve) -> String {
    prose_with(text, resolve, true)
}

/// What a block tag says: a `{@snippet}` in it is not read as one, jdtls
/// writes it as it is, its lines run together.
fn tag_prose(text: &str, resolve: &dyn Resolve) -> String {
    prose_with(text, resolve, false)
}

/// The prose of a description: with its `{@snippet}`s as code where the
/// level knows the tag, else as the text they are written as, the rest of
/// the prose around them.
fn description_prose(text: &str, resolve: &dyn Resolve, snippet_tags: bool) -> String {
    if snippet_tags || !text.contains("{@snippet") {
        return prose(text, resolve);
    }
    let shielded =
        without_final_snippet_brace(text).replace("{@snippet", &format!("{SNIPPET_TEXT}@snippet"));
    prose_with(&shielded, resolve, false).replace(SNIPPET_TEXT, "{")
}

/// `text` without the `}` that closes its last `{@snippet` where nothing
/// but white space follows it: JDT's parser fails inside the tag below Java
/// 18 and the description ends with the text the snippet holds, the closing
/// brace not part of it (`ByteBuffer.get(byte[])`, `Buffer`).
fn without_final_snippet_brace(text: &str) -> String {
    if let Some(start) = text.rfind("{@snippet")
        && let Some(end) = closing_brace(&text[start + 1..]).map(|at| start + 1 + at)
        && text[end + 1..].trim().is_empty()
    {
        return format!("{}{}", &text[..end], &text[end + 1..]);
    }
    text.to_owned()
}

/// The `{` of a `{@snippet` that is text, not a tag.
const SNIPPET_TEXT: char = '\u{e014}';

fn prose_with(text: &str, resolve: &dyn Resolve, with_snippets: bool) -> String {
    // A backtick of the text is not the markup's.
    let text = text.trim().replace('`', &BACKTICK.to_string());
    let (text, mut blocks) = if with_snippets {
        snippets(&text)
    } else {
        (text, Vec::new())
    };
    let text = quoted_code_blocks(&text, &mut blocks);
    let text = marked_broken_anchor_links(&text);
    let text = shielded_code_markup(&text);
    let mut markdown = laid_out_tables(&escaped_markdown(&inline_tags(
        &html_to_markdown(&text),
        resolve,
    )))
    .replace(ESCAPED_STAR, "\\*")
    .replace(KEPT_BACKSLASH, "\\");
    for (index, block) in blocks.iter().enumerate() {
        markdown = markdown.replace(&format!("{SNIPPET_OPEN}{index}{SNIPPET_CLOSE}"), block);
    }
    markdown
}

/// The mark of a `{@snippet}` still to be put in its place, and of the
/// end of one: jdtls writes the lines of a snippet each with a line break
/// of its own, the last included, which nothing after it may eat.
const SNIPPET_OPEN: char = '\u{5}';
const SNIPPET_CLOSE: char = '\u{6}';
const SNIPPET_END: char = '\u{7}';
/// The end of a snippet quoted in a `<blockquote>`: jdtls ends the whole
/// text with a line break after it.
const QUOTED_END: char = '\u{e016}';

/// Markdown as it is shown: the line break a snippet ends with kept where
/// nothing follows it, its mark gone elsewhere.
fn finished(markdown: String) -> String {
    if markdown.contains(QUOTED_END) {
        return format!("{}\n", markdown.replace(QUOTED_END, "").trim_end());
    }
    match markdown.strip_suffix(SNIPPET_END) {
        Some(rest) => format!("{}\n", rest.replace(SNIPPET_END, "")),
        None => markdown.replace(SNIPPET_END, ""),
    }
}

/// `{@linkplain` with its reference to another page's anchor on the next
/// line (`java.lang##wrapperClass`): the reference marked with
/// [`ESCAPED_STAR`], for the `*` JDT keeps of that line.
fn marked_broken_anchor_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{@link") {
        let after_name = start + "{@link".len();
        let name_end = after_name
            + rest[after_name..]
                .strip_prefix("plain")
                .map_or(0, |_| "plain".len());
        out.push_str(&rest[..name_end]);
        rest = &rest[name_end..];
        let space = rest.len() - rest.trim_start().len();
        let target = rest[space..]
            .split(|character: char| character.is_whitespace() || character == '}')
            .next()
            .unwrap_or_default();
        if space > 0
            && rest[..space].contains('\n')
            && target.contains("##")
            && !target.starts_with("##")
        {
            out.push(' ');
            out.push(ESCAPED_STAR);
            rest = &rest[space..];
        }
    }
    out.push_str(rest);
    out
}

/// The `\` and the `*` of the text, outside code, written `\\` and `\*` as
/// Markdown wants them; the `*` the converter wrote ([`STAR`]) are the real
/// ones.
fn escaped_markdown(markdown: &str) -> String {
    let mut out = String::with_capacity(markdown.len());
    let mut in_code = false;
    let mut in_fence = false;
    for (index, line) in markdown.split('\n').enumerate() {
        if index > 0 {
            out.push('\n');
        }
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            out.push_str(&line.replace(STAR, "*").replace(BACKTICK, "`"));
            continue;
        }
        if in_fence {
            out.push_str(&line.replace(STAR, "*").replace(BACKTICK, "`"));
            continue;
        }
        let characters: Vec<char> = line.chars().collect();
        for (at, &character) in characters.iter().enumerate() {
            match character {
                '`' => in_code = !in_code,
                '\\' | '*' if !in_code => out.push('\\'),
                // `&lt;!DOCTYPE` is `\<!DOCTYPE`: a `<!` and a letter would
                // open a declaration.
                '<' if !in_code
                    && characters.get(at + 1) == Some(&'!')
                    && characters
                        .get(at + 2)
                        .is_some_and(char::is_ascii_alphabetic) =>
                {
                    out.push('\\');
                }
                _ => {}
            }
            match character {
                STAR => out.push('*'),
                BACKTICK if in_code => out.push('`'),
                BACKTICK => out.push_str("\\`"),
                other => out.push(other),
            }
        }
    }
    out
}

/// Java's `\uXXXX` escapes read, once, as the compiler reads them before
/// the comment: `\u005Cu0130` is the text `\u0130`.
fn unicode_escapes(text: &str) -> String {
    if !text.contains("\\u") {
        return text.to_owned();
    }
    let characters: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        let escaped = index > 0 && characters[index - 1] == '\\' && {
            // An even run of backslashes before this one escapes it.
            let run = characters[..index]
                .iter()
                .rev()
                .take_while(|before| **before == '\\')
                .count();
            run % 2 == 1
        };
        if character == '\\' && !escaped && characters.get(index + 1) == Some(&'u') {
            let mut at = index + 1;
            while characters.get(at) == Some(&'u') {
                at += 1;
            }
            let digits: String = characters
                .get(at..at + 4)
                .map(|digits| digits.iter().collect())
                .unwrap_or_default();
            if let Some(decoded) = u32::from_str_radix(&digits, 16)
                .ok()
                .and_then(char::from_u32)
            {
                out.push(decoded);
                index = at + 4;
                continue;
            }
        }
        out.push(character);
        index += 1;
    }
    out
}

/// A Javadoc comment's description and its block tags, each with its
/// lines.
fn javadoc_parts(comment: &str) -> (String, Vec<(String, String)>) {
    let comment = unicode_escapes(comment);
    let body = comment.trim_start_matches("/**").trim_end_matches("*/");
    let lines: Vec<&str> = body
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            // The space after the `*` is the text's, as JDT keeps it.
            trimmed.strip_prefix('*').unwrap_or(trimmed).trim_end()
        })
        .collect();
    let mut description = String::new();
    let mut tags: Vec<(String, String)> = Vec::new();
    // A `{@snippet …}` holds lines that may look like tags.
    let mut open_braces = 0i32;
    // A blank line after a tag's text, before the next tag.
    let mut blank_after_tag = false;
    let mut blank_after_empty_tag = false;
    for line in lines {
        let starts_tag = open_braces == 0
            && line.trim_start().starts_with('@')
            && line.trim_start()[1..]
                .starts_with(|character: char| character.is_ascii_alphabetic());
        for character in line.chars() {
            match character {
                '{' => open_braces += 1,
                '}' => open_braces -= 1,
                _ => {}
            }
        }
        open_braces = open_braces.max(0);
        if starts_tag {
            // JDT keeps the line break of the blank line between a note and a `@see`
            // after it.
            let next = line.trim_start()[1..]
                .split_whitespace()
                .next()
                .unwrap_or_default();
            if blank_after_tag
                && next == "see"
                && let Some((name, text)) = tags.last_mut()
                && matches!(name.as_str(), "apiNote" | "implSpec" | "implNote")
            {
                text.push('\n');
            }
            // A custom tag with no text, a blank line and then a tag: the
            // line break of the blank line stays with it.
            if blank_after_empty_tag
                && let Some((name, text)) = tags.last_mut()
                && text.is_empty()
                && !STANDARD_TAGS.contains(&name.as_str())
            {
                text.push('\n');
            }
            blank_after_tag = false;
            blank_after_empty_tag = false;
            let line = line.trim_start();
            let (tag, rest) = line[1..]
                .split_once(char::is_whitespace)
                .unwrap_or((&line[1..], ""));
            tags.push((tag.to_owned(), rest.trim().to_owned()));
        } else if let Some((_, text)) = tags.last_mut() {
            // The lines of a `<pre>` keep their indentation, blank ones too.
            let in_pre = text.matches("<pre").count() > text.matches("</pre").count();
            if in_pre {
                text.push('\n');
                text.push_str(line);
            } else if line.trim().is_empty() {
                blank_after_tag = !text.is_empty();
                blank_after_empty_tag = text.is_empty();
            } else {
                blank_after_tag = false;
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(line.trim());
            }
        } else {
            description.push_str(line);
            description.push('\n');
        }
    }
    // A `{@return …}` is also what the method returns, as a tag.
    if !tags.iter().any(|(name, _)| name == "return")
        && let Some(start) = description.find("{@return")
        && let Some(end) = closing_brace(&description[start + 1..])
    {
        let argument = &description[start + "{@return".len()..start + 1 + end];
        tags.push(("return".to_owned(), argument.trim().to_owned()));
    }
    (description, tags)
}

/// The block tags after `markdown`, as jdtls lists them: the ones it
/// knows under their heading, in its order (`@see` without one), then any
/// other under its own name (`@jls`).
fn javadoc_with_tags(
    mut markdown: String,
    tags: &[(String, String)],
    resolve: &dyn Resolve,
) -> String {
    // `@exception` is `@throws`.
    const HEADINGS: &[(&[&str], Option<&str>)] = &[
        (&["param"], Some("Parameters:")),
        (&["return"], Some("Returns:")),
        (&["throws", "exception"], Some("Throws:")),
        (&["since"], Some("Since:")),
        (&["uses"], Some("Uses:")),
        (&["provides"], Some("Provides:")),
        (&["author"], Some("Author:")),
        (&["see"], Some("See Also:")),
        (&["apiNote"], Some("API Note:")),
        (&["implSpec"], Some("Impl Spec:")),
        (&["implNote"], Some("Impl Note:")),
        (&["deprecated"], Some("Deprecated.")),
    ];
    const SKIPPED: &[&str] = &[
        "inheritDoc",
        "hidden",
        "serial",
        "serialData",
        "serialField",
        "version",
    ];
    let known: Vec<&str> = HEADINGS
        .iter()
        .flat_map(|(names, _)| names.iter().copied())
        .collect();
    let mut sections: Vec<(String, Vec<String>)> = Vec::new();
    // What a `@param <T>` documents is listed before the parameters.
    let is_type_parameter = |name: &str, text: &str| name == "param" && text.starts_with('<');
    let type_parameters: Vec<String> = tags
        .iter()
        .filter(|(name, text)| is_type_parameter(name, text))
        .map(|(_, text)| {
            let (first, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
            let first = first.replace('<', "\\<").replace('>', "\\>");
            format!("**{first}** {}", tag_prose(rest, resolve))
                .trim_end()
                .to_owned()
        })
        .collect();
    if !type_parameters.is_empty() {
        sections.push(("**Type Parameters:**".to_owned(), type_parameters));
    }
    for (names, heading) in HEADINGS {
        let entries: Vec<String> = tags
            .iter()
            .filter(|(name, text)| names.contains(&name.as_str()) && !is_type_parameter(name, text))
            .map(|(name, text)| {
                let entry = match name.as_str() {
                    "param" => {
                        let (first, rest) =
                            text.split_once(char::is_whitespace).unwrap_or((text, ""));
                        format!("**{first}** {}", tag_prose(rest, resolve))
                            .trim_end()
                            .to_owned()
                    }
                    // A tag with no name: its first line as text, then
                    // the rest after the ` - ` jdtls puts after a name.
                    "throws" | "exception" if text.starts_with(NAMELESS) => {
                        let nameless = &text[NAMELESS.len_utf8()..];
                        let (first, rest) = nameless.split_once('\n').unwrap_or((nameless, ""));
                        match tag_prose(rest, resolve) {
                            described if described.is_empty() => tag_prose(first, resolve),
                            described => format!("{} - {described}", tag_prose(first, resolve)),
                        }
                    }
                    "throws" | "exception" => {
                        let (first, rest) =
                            text.split_once(char::is_whitespace).unwrap_or((text, ""));
                        let thrown = match resolve.link(first) {
                            Some(at) => format!("[{first}]({at})"),
                            None => format!("**{first}**"),
                        };
                        match tag_prose(rest, resolve) {
                            described if described.is_empty() => thrown,
                            described => format!("{thrown} - {described}"),
                        }
                    }
                    "see" => see(text, resolve),
                    _ => tag_prose(text, resolve),
                };
                if text.ends_with('\n') {
                    format!("{entry}\n")
                } else {
                    entry
                }
            })
            .collect();
        if !entries.is_empty() {
            sections.push((
                heading
                    .map(|heading| format!("**{heading}**"))
                    .unwrap_or_default(),
                entries,
            ));
        }
    }
    for (name, text) in tags {
        if known.contains(&name.as_str()) || SKIPPED.contains(&name.as_str()) {
            continue;
        }
        let text_ends_with_break = text.ends_with('\n');
        let text = tag_prose(text, resolve);
        let entries = if text.is_empty() {
            Vec::new()
        } else {
            vec![text]
        };
        // A blank line after the tag stays as a line break, as for the
        // known tags above.
        let kept_line = if entries.is_empty() && text_ends_with_break {
            "\n"
        } else {
            ""
        };
        sections.push((format!("**@{name}**{kept_line}"), entries));
    }
    // The description, a blank line, then the sections one under another.
    let mut lines: Vec<String> = Vec::new();
    for (heading, entries) in sections {
        if heading.is_empty() {
            lines.extend(
                entries
                    .iter()
                    .map(|entry| format!("* {}", continued(entry, 2))),
            );
            continue;
        }
        lines.push(format!("* {heading}"));
        // jdtls splits two parameters into lists of their own when one of
        // them has nothing said: `<!-- -->` stands between them.
        let bare = |entry: &String| {
            entry.starts_with("**") && entry.ends_with("**") && !entry.contains(' ')
        };
        // The same markup lists the type parameters.
        let parameters = heading == "**Parameters:**" || heading == "**Type Parameters:**";
        for (at, entry) in entries.iter().enumerate() {
            if parameters && at > 0 && (bare(entry) || bare(&entries[at - 1])) {
                lines.push(String::new());
                lines.push("  <!-- -->".to_owned());
                lines.push(String::new());
            }
            lines.push(format!("  * {}", continued(entry, 4)));
        }
    }
    if !markdown.is_empty() && !lines.is_empty() {
        markdown.push_str("\n\n");
    }
    markdown.push_str(&lines.join("\n"));
    // A line break a tag keeps (its blank line) stays.
    markdown
        .trim_start()
        .trim_end_matches([' ', '\t'])
        .to_owned()
}

/// A list item's `entry` with the lines after its first indented by `by`
/// spaces, as the item's text goes on under it; a blank line stays blank.
fn continued(entry: &str, by: usize) -> String {
    let margin = " ".repeat(by);
    let mut lines = entry.split('\n');
    let mut out = lines.next().unwrap_or_default().to_owned();
    for line in lines {
        out.push('\n');
        if !line.is_empty() {
            out.push_str(&margin);
            out.push_str(line);
        }
    }
    out
}

/// An `@see` reference: a link to what it names where that exists, the
/// link it writes (`<a href>`) or its text.
fn see(text: &str, resolve: &dyn Resolve) -> String {
    let text = text.trim();
    if text.starts_with('<') || text.starts_with('"') {
        return prose(text, resolve);
    }
    let (target, label) = split_reference(text);
    if let Some((page, anchor)) = target.split_once("##") {
        return format!("{page}{}", after_anchor(anchor, label.trim()));
    }
    link_text(target, label.trim(), resolve).replace(KEPT_BACKSLASH, "\\")
}

/// What follows the page of a link to one of its anchors (`##stdout.encoding
/// stdout.encoding`): what of the anchor follows the name it starts with
/// (`.encoding`, `-name` of `binary-name`), a space and the label; the label
/// alone where the anchor is one name. JDT reads `#` and the name after it
/// as a member and the rest as text.
fn after_anchor(anchor: &str, label: &str) -> String {
    // jdtls reads the label's first line only: what follows the line break
    // (`optional\noperations`) is dropped.
    let label = label.trim().lines().next().unwrap_or_default().trim_end();
    let name_end = anchor
        .find(|character: char| {
            !(character.is_alphanumeric() || character == '_' || character == '$')
        })
        .unwrap_or(anchor.len());
    match &anchor[name_end..] {
        "" => label.to_owned(),
        tail => format!("{tail} {label}").trim_end().to_owned(),
    }
}

/// A reference's target and its label: the target ends at the first white
/// space outside parentheses, as in `URL#URL(java.net.URL, String) label`.
fn split_reference(text: &str) -> (&str, &str) {
    let mut depth = 0usize;
    for (index, character) in text.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if character.is_whitespace() && depth == 0 => {
                return (&text[..index], &text[index..]);
            }
            _ => {}
        }
    }
    (text, "")
}

/// A `{@link target label}` as jdtls writes it: `[label](where)` where the
/// target exists, the label (or the target, `#` read as `.`) as text where
/// it does not.
fn link_text(target: &str, label: &str, resolve: &dyn Resolve) -> String {
    let shown = if label.is_empty() {
        // An array's brackets are `char \[\]`, as JDT prints and Markdown
        // wants them.
        target
            .trim_start_matches('#')
            .replace('#', ".")
            .replace("...", "")
            .replace("[]", &format!(" {KEPT_BACKSLASH}[{KEPT_BACKSLASH}]"))
    } else if resolve.link(target).is_some() {
        // A written label's brackets too (`read(byte[], int, int)`), inside a
        // link.
        label.replace("[]", &format!("{KEPT_BACKSLASH}[{KEPT_BACKSLASH}]"))
    } else {
        label.to_owned()
    };
    match resolve.link(target) {
        Some(at) => format!("[{shown}]({at})"),
        None if label.is_empty() && !target.contains('#') => format!("`{shown}`"),
        None => shown,
    }
}

/// `text` with each `{@snippet : …}` of it replaced by a mark, and the
/// snippets as jdtls writes them: each line, its indentation gone and a
/// `@highlight`ed text in bold, ended by a line break of its own.
fn snippets(text: &str) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut blocks = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("{@snippet") {
        out.push_str(&rest[..start]);
        let inside = &rest[start + 1..];
        let Some(end) = closing_brace(inside) else {
            out.push_str(&rest[start..]);
            return (out, blocks);
        };
        let body = &inside[..end];
        let code = body.split_once(':').map_or("", |(_, code)| code);
        let code = code.strip_prefix('\n').unwrap_or(code);
        // A snippet alone in a `<blockquote>` is jdtls's text of it, quoted.
        let after = &inside[end + 1..];
        let before = out.trim_end().strip_suffix("<blockquote>");
        let closing = after.trim_start().strip_prefix("</blockquote>");
        if let (Some(before), Some(closing)) = (before, closing) {
            let before = before.trim_end().to_owned();
            out = before;
            let lines: Vec<&str> = code.trim_end().lines().map(str::trim).collect();
            let quoted: String = lines
                .iter()
                .enumerate()
                .map(|(at, line)| format!("\n>     {}{line}", if at == 0 { "SNIPPET" } else { "" }))
                .collect();
            out.push_str(&format!("{SNIPPET_OPEN}{}{SNIPPET_CLOSE}", blocks.len()));
            blocks.push(format!("\n>{quoted}\n>     SNIPPET{QUOTED_END}"));
            rest = closing;
            continue;
        }
        let lines = snippet_lines(code);
        // The mark is a paragraph of its own.
        out.push_str(&format!(
            "<p>{SNIPPET_OPEN}{}{SNIPPET_CLOSE}</p>",
            blocks.len()
        ));
        let written: String = lines.iter().map(|line| format!("{line}  \n")).collect();
        blocks.push(format!(
            "{}{SNIPPET_END}",
            written.strip_suffix('\n').unwrap_or(&written)
        ));
        rest = &inside[end + 1..];
    }
    out.push_str(rest);
    (out, blocks)
}

/// A `<blockquote>` of a sentence and a `<pre>{@code …}</pre>`: jdtls
/// writes the sentence on the line of the text before it (the blank line
/// between gone) and the code, each line indented as code, behind a quote
/// of its own, with no fence. The block goes behind a mark, as a snippet.
fn quoted_code_blocks(text: &str, blocks: &mut Vec<String>) -> String {
    const OPEN: &str = "<blockquote>";
    const CODE: &str = "<pre>{@code";
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(OPEN) {
        let inner_start = start + OPEN.len();
        let Some(close) = rest[inner_start..].find("</blockquote>") else {
            break;
        };
        let inner = &rest[inner_start..inner_start + close];
        let after = &rest[inner_start + close + "</blockquote>".len()..];
        let parts = inner.split_once(CODE).and_then(|(sentence, code)| {
            let code = code
                .strip_suffix("}</pre>")
                .or_else(|| code.trim_end().strip_suffix("}</pre>"))?;
            let plain = !sentence.contains(['{', '<', '>']);
            plain.then_some((sentence.trim(), code))
        });
        let Some((sentence, code)) = parts else {
            out.push_str(&rest[..inner_start]);
            rest = &rest[inner_start..];
            continue;
        };
        let lines: Vec<String> = code
            .split('\n')
            .map(|line| {
                if line.is_empty() {
                    ">".to_owned()
                } else {
                    format!(">     {line}")
                }
            })
            .collect();
        let before = rest[..start].trim_end();
        out.push_str(before);
        if !before.is_empty() {
            out.push(' ');
        }
        out.push_str(&format!("{SNIPPET_OPEN}{}{SNIPPET_CLOSE}", blocks.len()));
        blocks.push(format!("{sentence}\n>\n{}\n", lines.join("\n")));
        rest = after.trim_start();
    }
    out.push_str(rest);
    out
}

/// The lines of a snippet's code. A `// @link substring="…" target="…" :`
/// line is no line: it links the substring in the line after it (or, at
/// the end of a line, in that line). jdtls writes a linked line as code
/// with its spaces joined, the linked text as `code`, after `SNIPPET`.
fn snippet_lines(code: &str) -> Vec<String> {
    let attribute = |comment: &str| {
        comment
            .split_once("substring=\"")
            .and_then(|(_, rest)| rest.split_once('"'))
            .map(|(substring, _)| substring.to_owned())
    };
    let linked = |line: &str, substring: &str| {
        let joined = line.split_whitespace().collect::<Vec<_>>().join(" ");
        format!(
            "SNIPPET{}",
            joined.replacen(substring, &format!("`{substring}`"), 1)
        )
    };
    let mut lines = Vec::new();
    let mut pending: Option<String> = None;
    for line in code.split('\n') {
        if let Some((before, comment)) = line.split_once("// @link") {
            let substring = attribute(comment);
            if before.trim().is_empty() && comment.trim_end().ends_with(':') {
                pending = substring;
                continue;
            }
            if let Some(substring) = substring {
                lines.push(linked(before.trim(), &substring));
                continue;
            }
        }
        match pending.take() {
            Some(substring) => lines.push(linked(line.trim(), &substring)),
            None => lines.push(highlighted(line)),
        }
    }
    lines
}

/// A snippet's line with its `// @highlight substring="…"` applied.
fn highlighted(line: &str) -> String {
    let Some((code, comment)) = line.split_once("// @highlight") else {
        return line.trim().to_owned();
    };
    let code = code.trim();
    let substring = comment
        .split_once("substring=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(substring, _)| substring);
    match substring {
        Some(substring) if !substring.is_empty() => {
            code.replacen(substring, &format!("**{substring}**"), 1)
        }
        _ => format!("**{}**", code.trim()),
    }
}

/// Where the `}` closing a tag that starts `text` (after its `{`) is.
fn closing_brace(text: &str) -> Option<usize> {
    let mut depth = 1;
    for (index, character) in text.char_indices() {
        match character {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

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
        markdown.push_str("\n\n<br />");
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
                line => format!("    {line}"),
            }))
            .collect(),
    )
}

/// The marks of a table before its layout: where it starts (and whether a
/// quote holds it), and what ends a cell, a cell of a header, a cell that
/// spans more columns, and a row.
const TABLE_START: char = '\u{e00a}';
const TABLE_CELL: char = '\u{e00b}';
const TABLE_ROW: char = '\u{e00c}';
const TABLE_SPAN: char = '\u{e00d}';
const TABLE_HEADER: char = '\u{e00f}';
const TABLE_CAPTION: char = '\u{e010}';

/// What is in `table` (between `<table>` and `</table>`), as marks for
/// [`laid_out_tables`]: header rows, body rows (`<th>` bold there), the
/// caption.
fn raw_table(table: &str, quoted: bool) -> String {
    let mut out = String::new();
    out.push(TABLE_START);
    out.push(if quoted { 'q' } else { 'p' });
    if let Some(start) = table.find("<caption>") {
        let caption = &table[start + "<caption>".len()..];
        let caption = &caption[..caption.find("</caption>").unwrap_or(caption.len())];
        out.push(TABLE_CAPTION);
        out.push_str(&table_cell_text(caption, false));
        out.push(TABLE_CAPTION);
    }
    let head_end = table.find("</thead>");
    let mut rest = table;
    let mut first = true;
    while let Some(row) = rest.find("<tr") {
        let after = &rest[row..];
        let Some(open_end) = after.find('>') else {
            break;
        };
        let end = after.find("</tr>").unwrap_or(after.len());
        let body = &after[open_end + 1..end.max(open_end + 1)];
        let in_head = head_end.is_some_and(|head| table.len() - rest.len() + row < head)
            || (head_end.is_none() && first);
        first = false;
        let mut cells = body;
        let mut line = String::new();
        while let Some(cell) = ["<th", "<td"]
            .iter()
            .filter_map(|tag| cells.find(tag).map(|at| (at, *tag)))
            .filter(|(at, tag)| {
                cells[at + tag.len()..].starts_with(|c: char| c == '>' || c.is_ascii_whitespace())
            })
            .min()
        {
            let (at, tag) = cell;
            let from = &cells[at..];
            let Some(tag_end) = from.find('>') else { break };
            let attributes = &from[..tag_end];
            let close = format!("</{}>", &tag[1..]);
            let content_end = from.find(&close).unwrap_or(from.len());
            let content = &from[tag_end + 1..content_end.max(tag_end + 1)];
            let bold = tag == "<th" && !in_head;
            let spans = attributes
                .split("colspan=")
                .nth(1)
                .and_then(|value| {
                    value
                        .trim_start_matches(['"', '\''])
                        .split(|c: char| !c.is_ascii_digit())
                        .next()
                        .and_then(|digits| digits.parse::<usize>().ok())
                })
                .unwrap_or(1);
            line.push_str(&table_cell_text(content, bold));
            for _ in 1..spans {
                line.push(TABLE_SPAN);
            }
            line.push(TABLE_CELL);
            cells = from.get(content_end + close.len()..).unwrap_or_default();
        }
        if in_head {
            line.push(TABLE_HEADER);
        }
        out.push_str(&line);
        out.push(TABLE_ROW);
        rest = &after[end.min(after.len())..];
        if rest.starts_with("</tr>") {
            rest = &rest["</tr>".len()..];
        }
    }
    out
}

/// A table cell as Markdown, on one line.
fn table_cell_text(content: &str, bold: bool) -> String {
    let content = if bold && !content.trim().is_empty() {
        format!("<b>{}</b>", content.trim())
    } else {
        content.to_owned()
    };
    let text = inline_html_to_markdown(&content).join(" ");
    let text = text.replace(['\u{e000}', '\u{e001}'], "");
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.replace('|', "\\|")
}

/// The tables of `markdown` (see [`raw_table`]) as Markdown tables: rows of
/// `| cell |`, the dashes under the header as wide as the widest cell of
/// the column and two more, the caption in brackets after it, each line
/// quoted where a quote held the table.
fn laid_out_tables(markdown: &str) -> String {
    if !markdown.contains(TABLE_START) {
        return without_link_widths(markdown).0;
    }
    let mut out = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(start) = rest.find(TABLE_START) {
        out.push_str(&rest[..start]);
        let after = &rest[start + TABLE_START.len_utf8()..];
        let quoted = after.starts_with('q');
        let after = &after[1..];
        let end = after
            .rfind(TABLE_ROW)
            .map_or(0, |at| at + TABLE_ROW.len_utf8());
        let (table, tail) = after.split_at(end);
        rest = tail;
        let (caption, table) = match table.strip_prefix(TABLE_CAPTION) {
            Some(inner) => {
                let close = inner.find(TABLE_CAPTION).unwrap_or(inner.len());
                (
                    Some(inner[..close].to_owned()),
                    inner
                        .get(close + TABLE_CAPTION.len_utf8()..)
                        .unwrap_or_default(),
                )
            }
            None => (None, table),
        };
        // A row: its cells (the empty cells of a spanning cell are the
        // marks), and whether it is a header.
        let rows: Vec<(Vec<(String, isize)>, bool)> = table
            .split(TABLE_ROW)
            .filter(|row| !row.is_empty())
            .map(|row| {
                let header = row.ends_with(TABLE_HEADER);
                let row = row.trim_end_matches(TABLE_HEADER);
                let cells = row
                    .split(TABLE_CELL)
                    .filter(|cell| !cell.is_empty())
                    .map(without_link_widths)
                    .collect();
                (cells, header)
            })
            .collect();
        let mut widths: Vec<usize> = Vec::new();
        for (cells, _) in &rows {
            for (column, (cell, longer)) in cells.iter().enumerate() {
                if cell.contains(TABLE_SPAN) {
                    continue;
                }
                let length = (cell.chars().count() as isize + longer).max(0) as usize + 2;
                if widths.len() <= column {
                    widths.resize(column + 1, 3);
                }
                widths[column] = widths[column].max(length);
            }
        }
        let prefix = if quoted { "> " } else { "" };
        let mut lines: Vec<String> = Vec::new();
        let mut separated = false;
        for (index, (cells, header)) in rows.iter().enumerate() {
            let mut line = String::from("|");
            for (cell, _) in cells {
                let spans = cell.matches(TABLE_SPAN).count();
                line.push_str(&format!(" {} |", cell.replace(TABLE_SPAN, "")));
                line.push_str(&"|".repeat(spans));
            }
            lines.push(format!("{prefix}{line}"));
            if (*header || index == 0) && !separated {
                separated = true;
                let dashes: Vec<String> = widths.iter().map(|width| "-".repeat(*width)).collect();
                lines.push(format!("{prefix}|{}|", dashes.join("|")));
            }
        }
        if let Some(caption) = caption {
            lines.push(format!("{prefix}[{caption}]"));
        }
        out.push_str(&lines.join("\n"));
    }
    out.push_str(rest);
    without_link_widths(&out).0
}

/// What follows a link in a table's cell: how much longer jdtls's own link
/// is than ours ([`Resolve::link_length`]), between [`LINK_WIDTH`]s, `p`
/// before a gain and `m` before a loss; nothing where they are as long.
fn link_width(target: &str, resolve: &dyn Resolve) -> String {
    let Some((ours, theirs)) = resolve.link(target).zip(resolve.link_length(target)) else {
        return String::new();
    };
    let ours = ours.chars().count();
    match theirs.cmp(&ours) {
        std::cmp::Ordering::Equal => String::new(),
        std::cmp::Ordering::Greater => format!("{LINK_WIDTH}p{}{LINK_WIDTH}", theirs - ours),
        std::cmp::Ordering::Less => format!("{LINK_WIDTH}m{}{LINK_WIDTH}", ours - theirs),
    }
}

/// `text` without its [`link_width`] marks, and how much longer jdtls's
/// links in it are.
fn without_link_widths(text: &str) -> (String, isize) {
    if !text.contains(LINK_WIDTH) {
        return (text.to_owned(), 0);
    }
    let mut out = String::with_capacity(text.len());
    let mut longer = 0;
    let mut parts = text.split(LINK_WIDTH);
    out.push_str(parts.next().unwrap_or_default());
    while let Some(mark) = parts.next() {
        let amount: isize = mark
            .get(1..)
            .and_then(|digits| digits.parse().ok())
            .unwrap_or(0);
        longer += if mark.starts_with('m') {
            -amount
        } else {
            amount
        };
        out.push_str(parts.next().unwrap_or_default());
    }
    (out, longer)
}

/// The mark around how much longer jdtls's link is ([`link_width`]).
const LINK_WIDTH: char = '\u{e012}';

/// The link jdtls writes to a declaration of the JDK, in a project built
/// by Maven (m2e marks the JDK's entry `maven.pomderived`) on a JDK 11 or
/// later (whose javadoc jdtls names by its version): its class file's
/// handle (JDT's memento of the project, the JDK's `jrt-fs.jar` and
/// module, the entry's attributes, the package and the class file) as the
/// query of a `jdt://contents/<module>/<package>/<source file>` URI, and
/// the line of the declaration's name as its fragment. `None` for
/// any other project or JDK.
#[allow(clippy::too_many_arguments)]
pub fn jdtls_jdk_link(
    project: &str,
    maven: bool,
    jdk_home: &str,
    jdk_major: u32,
    module: &str,
    package: &str,
    source_file: &str,
    class_file: &str,
    line: u32,
) -> Option<String> {
    if !maven || jdk_major < 11 {
        return None;
    }
    let javadoc = format!("https://docs.oracle.com/en/java/javase/{jdk_major}/docs/api/");
    let mut handle = String::from("=");
    memento_escaped(&mut handle, project);
    handle.push('/');
    memento_escaped(
        &mut handle,
        &format!("{}/lib/jrt-fs.jar", jdk_home.trim_end_matches('/')),
    );
    handle.push('`');
    memento_escaped(&mut handle, module);
    for (name, value) in [
        ("javadoc_location", javadoc.as_str()),
        ("maven.pomderived", "true"),
    ] {
        handle.push_str("=/");
        memento_escaped(&mut handle, name);
        handle.push_str("=/");
        memento_escaped(&mut handle, value);
        handle.push_str("=/");
    }
    handle.push('<');
    memento_escaped(&mut handle, package);
    handle.push('(');
    memento_escaped(&mut handle, class_file);
    let mut uri = String::from("jdt://contents");
    uri_quoted(
        &mut uri,
        &format!("/{module}/{package}/{source_file}"),
        ";/:@&=+$,",
    );
    uri.push('?');
    uri_quoted(&mut uri, &handle, ";/?:@&=+$,[]");
    // JDTUtils.cleanupURL: every `(` escaped, else every `)`.
    let mut uri = if uri.contains('(') {
        uri.replace('(', "%28")
    } else {
        uri.replace(')', "%29")
    };
    uri.push_str(&format!("#{line}"));
    Some(uri)
}

/// `name` as JDT writes it in a handle: each delimiter of a handle after
/// a `\\` (`MementoTokenizer.escape`).
fn memento_escaped(out: &mut String, name: &str) {
    for character in name.chars() {
        if "!#%'(/<=@[\\]^`{|}~".contains(character) {
            out.push('\\');
        }
        out.push(character);
    }
}

/// `text` as `java.net.URI` quotes a part of a URI: a letter, a digit, a
/// mark (`-_.!~*'()`) or one of `allowed` as it is, any other character
/// as its UTF-8 bytes, `%` and two capital hex digits each.
fn uri_quoted(out: &mut String, text: &str, allowed: &str) {
    for character in text.chars() {
        if character.is_ascii_alphanumeric()
            || "-_.!~*'()".contains(character)
            || allowed.contains(character)
        {
            out.push(character);
        } else {
            let mut bytes = [0; 4];
            for byte in character.encode_utf8(&mut bytes).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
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
const MORE_SPACE: char = '\u{e009}';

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

fn decode_entities(text: &str) -> String {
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
fn inline_html_to_markdown(text: &str) -> Vec<String> {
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

/// `text` with each single line break between an `open` and the `close`
/// after it marked as one to keep ([`KEPT_BREAK`]), the space around it
/// gone: `<i>interrupted\n status</i>` reads `*interrupted\nstatus*`.
fn with_lines_kept_in(text: &str, open: &str, close: &str) -> String {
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
fn with_lines_joined_in(text: &str, open: &str, close: &str) -> String {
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
fn setext_headings(text: &str) -> String {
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
fn spaced_before_punctuation(text: &str) -> String {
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
                // nothing but space follows it.
                let text_follows = rest.chars().skip(1).any(|after| !after.is_whitespace());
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
            Some(punctuation) => matches!(punctuation, ',' | ';' | ':' | ')'),
            None => false,
        };
        if spaced {
            out.push(' ');
        }
    }
    out
}

/// What marks an `<i>` that ends with an anchor ([`inline_html_to_markdown`]).
const LINKED_EMPHASIS: char = '\u{e020}';

/// A backtick the text has, to be escaped ([`escaped_markdown`]).
const BACKTICK: char = '\u{e003}';

/// A `*` the converter writes (emphasis, a bullet), not one the text has:
/// those are escaped ([`escaped_markdown`]).
const STAR: char = '\u{e002}';

/// A line break that stays wherever it is: in the text of a link.
const KEPT_BREAK: char = '\u{2}';
/// A `\` the text is to have as it is, not escaped.
const KEPT_BACKSLASH: char = '\u{e004}';
/// A `*` written escaped, `\*`, whose backslash is not the text's own.
const ESCAPED_STAR: char = '\u{3}';

/// What a block element (`<p>`, `<dd>`) opening a paragraph is written as
/// before the paragraphs are read: a break, then [`BLOCK_MARK`].
const BLOCK: &str = "\n\n\u{1}";
const BLOCK_MARK: char = '\u{1}';
/// What marks a block element that was followed by a line break.
const LINE_AFTER_BLOCK: char = '\u{4}';
/// What marks loose text that follows a `</p>` on the next line: jdtls
/// starts it on the line after, not after a blank one.
const LINE_AFTER_PARAGRAPH: char = '\u{e005}';

/// `<a href="u">text</a>` as `[text](u)`; an anchor without a target
/// (`<a id="…">`) as its text.
fn anchors(text: &str) -> String {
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
                let text: Vec<&str> = inner.trim().lines().map(str::trim).collect();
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
fn shielded_code_markup(text: &str) -> String {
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
fn inline_tags(text: &str, resolve: &dyn Resolve) -> String {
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
                None => out.push_str(&format!("`{argument}`")),
            },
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
            _ => out.push_str(argument),
        }
        rest = &inside[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::{
        Resolve, Unresolved, html_to_markdown, javadoc_inherited, javadoc_markdown, javadoc_summary,
    };

    /// Every `{@link}` target is a place of the library.
    struct Library;

    impl Resolve for Library {
        fn link(&self, target: &str) -> Option<String> {
            Some(format!(
                "<library>/java.base/{}.java",
                target.split(['#', '(']).next().unwrap_or_default()
            ))
        }

        fn value(&self, _target: &str) -> Option<(String, String)> {
            None
        }

        fn doc_root(&self) -> Option<String> {
            Some("https://docs.example/api".to_owned())
        }
    }

    fn markdown(comment: &str) -> String {
        javadoc_markdown(comment, &Unresolved, None)
    }

    #[test]
    fn a_table_is_written_as_a_markdown_table() {
        // The table of `Charset`, as jdtls renders it: quoted, the dashes
        // two wider than the widest cell, the caption in brackets.
        let comment = "/**\n * Intro.\n *\n * <blockquote><table class=\"striped\" style=\"width:80%\">\n * <caption style=\"display:none\">Standard charsets</caption>\n * <thead>\n * <tr><th scope=\"col\">Charset</th><th scope=\"col\">Description</th></tr>\n * </thead>\n * <tbody>\n * <tr><th scope=\"row\">{@code US-ASCII}</th>\n *     <td>Seven-bit ASCII,\n *         a.k.a. {@code ISO646-US}</td></tr>\n * <tr><th scope=\"row\"><code>ISO-8859-1&nbsp;&nbsp;</code></th>\n *     <td>Latin</td></tr>\n * </tbody>\n * </table></blockquote>\n */";
        assert_eq!(
            markdown(comment),
            "Intro.\n\n> | Charset | Description |\n> |-------------------|-------------------------------------|\n> | **`US-ASCII`** | Seven-bit ASCII, a.k.a. `ISO646-US` |\n> | **`ISO-8859-1 `** | Latin |\n> [Standard charsets]"
        );
    }

    #[test]
    fn a_quoted_pre_block_keeps_its_lines_behind_the_quote() {
        // The comment of `String`, as jdtls 1.63 renders it.
        let comment = "/**\n * For example:\n * <blockquote><pre>\n *     String str = \"abc\";\n * </pre></blockquote><p>\n * is equivalent to:\n */";
        assert_eq!(
            markdown(comment),
            "For example:\n>\n> ```\n>      String str = \"abc\";\n>  \n> ```\n\n\nis equivalent to:"
        );
    }

    #[test]
    fn a_paragraph_alone_on_its_line_is_a_blank_line_more() {
        assert_eq!(
            markdown("/**\n * One.\n * <p>\n * Two. <p>Three.\n */"),
            "One.\n\n\nTwo.\n\nThree."
        );
    }

    #[test]
    fn a_pre_in_a_code_is_fenced_as_written() {
        let comment = "/**\n * E.g.:\n * <code><pre>Jsoup.connect(url)\n * .requestBody(json)\n * .post();</pre></code>\n * If any.\n */";
        assert_eq!(
            markdown(comment),
            "E.g.:\n\n```\nJsoup.connect(url)\n .requestBody(json)\n .post();\n```\n\nIf any."
        );
    }

    #[test]
    fn a_link_to_an_anchor_of_another_page_runs_its_name_into_the_label() {
        // As jdtls 1.64.0 renders them.
        let one_line = "/** One {@linkplain java.lang##wrapperClass wrapper class} end. */";
        assert_eq!(markdown(one_line), "One java.langwrapper class end.");
        let broken = "/**\n * Two {@linkplain\n * java.lang##wrapperClass wrapper class} end.\n */";
        assert_eq!(markdown(broken), "Two \\* java.langwrapper class end.");
        let unlabelled = "/** Five {@linkplain String##x} end. */";
        assert_eq!(markdown(unlabelled), "Five String end.");
        // jdtls on `Class.forName`: the name the anchor starts with goes,
        // what follows it stays.
        let hyphenated = "/** the {@linkplain ClassLoader##binary-name binary name} of it */";
        assert_eq!(
            markdown(hyphenated),
            "the ClassLoader-name binary name of it"
        );
    }

    #[test]
    fn a_link_to_a_dotted_anchor_keeps_what_follows_the_dot() {
        let comment = "/**\n * Is {@link ##stdout.encoding stdout.encoding}.\n * @see ##stdout.encoding stdout.encoding\n */";
        assert_eq!(
            markdown(comment),
            "Is .encoding stdout.encoding.\n\n* **See Also:**\n  * .encoding stdout.encoding"
        );
    }

    #[test]
    fn a_tag_in_capitals_is_the_same_tag() {
        assert_eq!(
            html_to_markdown("Classes use:\n<PRE>\n Object readResolve();\n</PRE><P>\nMore."),
            "Classes use:\n\n```\n Object readResolve();\n\n```\n\n\nMore."
        );
    }

    #[test]
    fn a_pre_block_is_fenced_on_lines_of_its_own() {
        assert_eq!(
            html_to_markdown("Use it so: <pre>\n  List&lt;String&gt; names;\n</pre> and done."),
            "Use it so:\n\n```\n  List<String> names;\n\n```\n\nand done."
        );
    }

    #[test]
    fn a_paragraph_keeps_its_lines_and_loose_text_is_joined() {
        assert_eq!(
            html_to_markdown("One line\nand the next.\n<p> A paragraph\nof two lines."),
            "One line and the next.\n\nA paragraph\nof two lines."
        );
    }

    #[test]
    fn a_unicode_escape_is_read_and_a_backslash_escaped() {
        let comment = "/**\n * Returns {@code \"T\\u005Cu0130\"}, where '\\u005Cu0130' is I.\n */";
        assert_eq!(
            markdown(comment),
            "Returns `\"T\\u0130\"`, where '\\\\u0130' is I."
        );
    }

    #[test]
    fn a_star_and_a_backtick_of_the_text_are_escaped() {
        assert_eq!(
            markdown("/**\n * Spaces * width, `{@code @}', {@code a * b}.\n */"),
            "Spaces \\* width, \\``@`', `a * b`."
        );
    }

    #[test]
    fn a_heading_and_an_anchor_are_markdown() {
        assert_eq!(
            html_to_markdown("<h4><a id=\"x\">Special</a></h4>\nText <a href=\"u\">there</a>."),
            "#### Special\n\nText [there](u)."
        );
    }

    #[test]
    fn an_anchor_is_read_in_capitals_and_an_address_is_written_bare() {
        let comment = "/**\n * <p>\n * See <A HREF=\"http://w/\"> http://w/</A> and\n * <A HREF=\"http://i/\"> RFC 2818 </A>\n * for\n */";
        assert_eq!(
            markdown(comment),
            "See <http://w/> and\n[RFC 2818](http://i/)\nfor"
        );
    }

    #[test]
    fn a_link_keeps_its_line_break_but_not_the_margin_after_it() {
        let comment = "/**\n * The <a href=\"C.html#u\">Unicode\n * code units</a> in it.\n */";
        assert_eq!(
            markdown(comment),
            "The [Unicode\ncode units](C.html#u) in it."
        );
    }

    #[test]
    fn a_non_breaking_space_is_a_space() {
        assert_eq!(
            markdown("/**\n * operator (&nbsp;+&nbsp;), and\n */"),
            "operator ( + ), and"
        );
    }

    #[test]
    fn emphasis_is_spaced_from_the_punctuation_after_it() {
        let comment = "/**\n * Is <em>notified</em> or <em>interrupted</em>.\n * By default <b>true</b>, and <i>n</i>; then.\n * See <i>The Spec</i>.\n * <p>\n * More <i>The Spec</i>. Then.\n */";
        assert_eq!(
            markdown(comment),
            "Is *notified* or *interrupted* . By default **true** , and *n* ; then. See *The Spec* .\n\n\nMore *The Spec* . Then."
        );
    }

    #[test]
    fn a_declaration_opening_written_as_an_entity_is_escaped() {
        assert_eq!(
            markdown(
                "/**\n * The name following &lt;!DOCTYPE is <code>&lt;!x</code>, then &lt;p&gt;.\n */"
            ),
            "The name following \\<!DOCTYPE is `<!x`, then <p>."
        );
    }

    #[test]
    fn markup_in_a_code_tag_is_written_as_it_is() {
        assert_eq!(
            markdown(
                "/**\n * On a {@code <div>} with an empty {@code <p>}, return\n * {@code <p></p>} or {@literal <i>x</i>}.\n */"
            ),
            "On a `<div>` with an empty `<p>`, return `<p></p>` or `<i>x</i>`."
        );
    }

    #[test]
    fn a_citation_is_written_without_its_tags() {
        assert_eq!(
            markdown("/**\n * As defined by <cite>The Spec</cite>. Then.\n */"),
            "As defined by The Spec. Then."
        );
    }

    #[test]
    fn an_anchor_quoted_with_apostrophes_is_a_link() {
        let comment = "/**\n * See <a href='http://x.org/a'>the spec</a>.\n */";
        assert_eq!(markdown(comment), "See [the spec](http://x.org/a).");
    }

    #[test]
    fn text_touching_a_paragraph_end_starts_on_the_next_line() {
        let comment = "/**\n * <p>Is set.</p>.\n */";
        assert_eq!(markdown(comment), "Is set.\n.");
    }

    #[test]
    fn a_full_stop_after_bold_is_spaced_except_in_a_paragraph_element() {
        let comment = "/**\n * Test it. <b>Case insensitive</b>.\n * <p>\n * Names are generally <b>case sensitive</b>. By default for HTML,\n * they are lower-case.\n * </p>\n */";
        assert_eq!(
            markdown(comment),
            "Test it. **Case insensitive** .\n\n\nNames are generally **case sensitive**. By default for HTML,\nthey are lower-case."
        );
    }

    #[test]
    fn the_block_tags_are_lines_one_under_another_after_the_description() {
        let comment = "/**\n * Text.\n * @since 9\n * @uses java.sql.Driver\n * @see String\n * @jls 9.6 Target\n * @moduleGraph\n */";
        assert_eq!(
            markdown(comment),
            "Text.\n\n* **Since:**\n  * 9\n* **Uses:**\n  * java.sql.Driver\n* **See Also:**\n  * `String`\n* **@jls**\n  * 9.6 Target\n* **@moduleGraph**"
        );
    }

    #[test]
    fn a_thrown_type_is_a_link_before_its_description() {
        let comment = "/**\n * Text.\n * @param <T> the type\n * @param in what to read\n * @throws IOException on IO error\n * @apiNote Note.\n * @implSpec Spec.\n * @implNote Notes.\n */";
        assert_eq!(
            javadoc_markdown(comment, &Library, None),
            "Text.\n\n* **Type Parameters:**\n  * **\\<T\\>** the type\n* **Parameters:**\n  * **in** what to read\n* **Throws:**\n  * [IOException](<library>/java.base/IOException.java) - on IO error\n* **API Note:**\n  * Note.\n* **Impl Spec:**\n  * Spec.\n* **Impl Note:**\n  * Notes."
        );
    }

    #[test]
    fn a_reference_with_a_space_in_its_parameters_is_one_target() {
        let comment = "/**\n * Use {@link Foo#padding(int, int) to go} or\n * @see URL#URL(java.net.URL, String)\n */";
        assert_eq!(
            javadoc_markdown(comment, &Library, None),
            "Use [to go](<library>/java.base/Foo.java) or\n\n* **See Also:**\n  * [URL.URL(java.net.URL, String)](<library>/java.base/URL.java)"
        );
    }

    #[test]
    fn an_array_in_a_reference_is_written_with_a_space_and_escaped() {
        assert_eq!(
            javadoc_markdown("/**\n * @see P#println(char[])\n */", &Library, None),
            "* **See Also:**\n  * [P.println(char \\[\\])](<library>/java.base/P.java)"
        );
    }

    /// jdtls writes the `[]` of an inline link's label as it does a
    /// reference's: one backslash each, not escaped again.
    #[test]
    fn an_array_in_an_inline_link_keeps_its_single_backslashes() {
        assert_eq!(
            javadoc_summary(
                "/** Equivalent to {@link P#println(char[])}. */",
                &Library,
                true
            ),
            "Equivalent to [P.println(char \\[\\])](<library>/java.base/P.java)."
        );
    }

    /// A `<blockquote>` of text and a `<pre>{@code` goes on the line of the
    /// text before it; its code is quoted and indented, with no fence, and
    /// the text after it follows on the next line.
    #[test]
    fn a_code_tag_in_a_quote_is_indented_and_quoted_with_no_fence() {
        let comment = "/**\n * Joins.\n *\n * <blockquote>For example,\n * <pre>{@code\n *     join(\"-\", a);\n *\n *     b();\n * }</pre></blockquote>\n *\n * Done.\n */";
        assert_eq!(
            javadoc_summary(comment, &Unresolved, true),
            "Joins. For example,\n>\n>\n>          join(\"-\", a);\n>\n>          b();\n>      \nDone."
        );
    }

    #[test]
    fn the_doc_root_is_where_the_documentation_is() {
        assert_eq!(
            javadoc_markdown(
                "/**\n * <a href=\"{@docRoot}/java.base/p.html#X\">Collections</a>\n */",
                &Library,
                None
            ),
            "[Collections](https://docs.example/api/java.base/p.html#X)"
        );
    }

    #[test]
    fn a_return_tag_of_the_description_is_also_a_tag() {
        assert_eq!(
            markdown("/**\n * {@return a string}\n *\n * Not null.\n */"),
            "Returns a string. Not null.\n\n* **Returns:**\n  * a string"
        );
    }

    #[test]
    fn what_a_method_overrides_is_said_under_the_description() {
        assert_eq!(
            javadoc_markdown(
                "/**\n * Compares.\n * @return yes\n */",
                &Unresolved,
                Some("**Overrides:** equals(...) in Object")
            ),
            "Compares.  \n**Overrides:** equals(...) in Object\n\n* **Returns:**\n  * yes"
        );
    }

    #[test]
    fn a_method_without_javadoc_shows_the_description_and_its_parameters_of_the_one_it_overrides() {
        let comment = "/**\n * Visits.\n * @param node the node\n * @return ignored\n * @throws IOException no\n */";
        let names = [
            ("node".to_owned(), "node".to_owned()),
            ("depth".to_owned(), "depth".to_owned()),
        ];
        assert_eq!(
            javadoc_inherited(
                comment,
                &Unresolved,
                Some("**Specified by:** head(...) in V"),
                &names,
                &[],
                true
            ),
            "Visits.  \n**Specified by:** head(...) in V\n\n* **Parameters:**\n  * **node** the node\n\n  <!-- -->\n\n  * **depth**\n* **Returns:**"
        );
        assert_eq!(
            javadoc_inherited(comment, &Unresolved, None, &[], &[], false),
            "Visits."
        );
    }

    #[test]
    fn a_tag_jdtls_does_not_know_is_listed_under_its_name() {
        let comment = "/**\n * Text.\n * @since 9\n * @jls 9.6 Target\n * @moduleGraph\n */";
        assert_eq!(
            markdown(comment),
            "Text.\n\n* **Since:**\n  * 9\n* **@jls**\n  * 9.6 Target\n* **@moduleGraph**"
        );
    }

    #[test]
    fn a_snippet_is_lines_each_ended_by_a_line_break() {
        let comment = "/**\n * A program.\n * {@snippet :\n *   say(\"hi\"); // @highlight substring=\"say\"\n *     more();\n * }\n */";
        assert_eq!(
            markdown(comment),
            "A program.\n\n**say**(\"hi\");  \nmore();  \n  \n"
        );
    }

    #[test]
    fn text_after_a_snippet_follows_its_last_line_break() {
        let comment = "/**\n * For example,\n *\n * {@snippet lang=java :\n * in = new R();\n * }\n *\n * will buffer.\n */";
        assert_eq!(
            markdown(comment),
            "For example,\n\nin = new R();  \n  \n\nwill buffer."
        );
    }
}

#[cfg(test)]
mod inherited_hover_tests {
    use super::*;

    fn markdown(comment: &str) -> String {
        javadoc_markdown(comment, &Unresolved, None)
    }

    #[test]
    fn a_type_in_a_code_tag_keeps_its_case() {
        assert_eq!(
            markdown("/** A {@code Collection<E>}. */"),
            "A `Collection<E>`."
        );
    }

    #[test]
    fn first_and_second_level_headings_are_underlined() {
        assert_eq!(
            markdown("/**\n * One.\n * <h2><a id=\"view\">View Collections</a></h2>\n * Two.\n */"),
            "One.\n\nView Collections\n----------------\n\nTwo."
        );
    }

    #[test]
    fn an_entity_is_the_character_and_an_anchor_of_the_page_its_text() {
        assert_eq!(
            markdown("/** A &mdash; <a href=\"#x\">b</a>. */"),
            "A \u{2014} b."
        );
    }

    #[test]
    fn a_literal_of_plain_words_is_the_words() {
        assert_eq!(
            markdown("/** Alphabet {@literal No. 1}, also. */"),
            "Alphabet No. 1, also."
        );
    }

    #[test]
    fn a_literal_arrow_is_escaped() {
        assert_eq!(
            markdown("/** name {@literal ->} value */"),
            "name -\\> value"
        );
    }

    /// jdtls's converter joins the lines of a citation, as it does those
    /// of text in no paragraph.
    #[test]
    fn a_citation_has_its_lines_joined() {
        assert_eq!(
            markdown(
                "/**\n * Intro.\n * <p>From Warren's <cite>Hacker's\n * Delight</cite>, (Addison\n * Wesley).\n */"
            ),
            "Intro.\n\nFrom Warren's Hacker's Delight, (Addison\nWesley)."
        );
    }

    #[test]
    fn a_list_ends_its_paragraph() {
        assert_eq!(
            markdown(
                "/**\n * Until:\n * <ul>\n * <li> One,\n * <li> Two.\n * </ul> Then three.\n */"
            ),
            "Until:\n\n* One,\n* Two.\n\nThen three."
        );
    }

    #[test]
    fn what_the_signature_declares_is_listed_bare() {
        let names = vec!["max".to_owned()];
        let thrown = vec!["IOException".to_owned()];
        assert_eq!(
            javadoc_markdown_of_method(
                "/** Reads. */",
                &Unresolved,
                None,
                &[],
                &names,
                &thrown,
                true
            ),
            "Reads.\n\n* **Parameters:**\n  * **max**\n* **Throws:**\n  * **IOException**"
        );
    }

    #[test]
    fn deprecated_comes_first_and_the_description_keeps_its_lines() {
        assert_eq!(
            markdown("/**\n * One\n * two.\n * @deprecated use it\n */"),
            "**Deprecated.** *use it*\n\nOne\ntwo."
        );
    }

    /// jdtls lists a type parameter the comment says nothing of after
    /// those it documents, as it does a parameter.
    #[test]
    fn a_type_parameter_with_nothing_said_is_listed_bare() {
        let types = vec!["K".to_owned(), "V".to_owned()];
        let names = vec!["key".to_owned()];
        assert_eq!(
            javadoc_markdown_of_method(
                "/**\n * Gets.\n * @param <V> the value\n * @return it\n */",
                &Unresolved,
                None,
                &types,
                &names,
                &[],
                true
            ),
            "Gets.\n\n* **Type Parameters:**\n  * **\\<V\\>** the value\n\n  <!-- -->\n\n  * **\\<K\\>**\n* **Parameters:**\n  * **key**\n* **Returns:**\n  * it"
        );
        // Type parameters alone do not make jdtls list the tags.
        assert_eq!(
            javadoc_markdown_of_method("/** Gets. */", &Unresolved, None, &types, &[], &[], true),
            "Gets."
        );
    }

    /// Below Java 18 (`Class.forName` hovered in a Java 8 project), a
    /// snippet is text, run together or kept on its lines as the text
    /// around it is, and the `@throws` after it have no name: as text,
    /// ` - ` after their first line, the exception the method declares
    /// listed again on its own.
    #[test]
    fn below_java_18_a_snippet_is_text_and_the_throws_after_it_have_no_name() {
        let comment = "/**\n * Is equivalent to:\n *\n * {@snippet lang=\"java\" :\n * forName(name)\n * }\n *\n * <p> For example:\n *\n * {@snippet lang=\"java\" :\n * Class<?> t = forName(\"T\");\n * }\n * <p>\n * Done.\n *\n * @param name the name\n * @throws LinkageError if the linkage fails\n * @throws ExceptionInInitializerError if it\n *         fails\n * @throws ClassNotFoundException if absent\n */";
        let names = vec!["name".to_owned()];
        let thrown = vec!["ClassNotFoundException".to_owned()];
        assert_eq!(
            javadoc_markdown_of_method(comment, &Unresolved, None, &[], &names, &thrown, false),
            "Is equivalent to: {@snippet lang=\"java\" : forName(name) }\n\nFor example:\n\n{@snippet lang=\"java\" :\nClass t = forName(\"T\");\n}\n\n\nDone.\n\n* **Parameters:**\n  * **name** the name\n* **Throws:**\n  * LinkageError if the linkage fails\n  * ExceptionInInitializerError if it - fails\n  * ClassNotFoundException if absent\n  * **ClassNotFoundException**"
        );
        // From Java 18 the snippet is code and the names are read.
        let read =
            javadoc_markdown_of_method(comment, &Unresolved, None, &[], &names, &thrown, true);
        assert!(
            read.contains("* **ClassNotFoundException** - if absent"),
            "{read}"
        );
        assert!(!read.contains("{@snippet"), "{read}");
    }

    /// Below Java 18 the `}` that closes the last snippet of a description
    /// is not part of the text (`ByteBuffer.get(byte[])`).
    #[test]
    fn below_java_18_the_closing_brace_of_a_last_snippet_is_dropped() {
        let comment = "/**\n * Same as\n *\n * {@snippet lang=java :\n *     src.get(a, 0, a.length)\n * }\n *\n * @param dst the array\n */";
        let names = vec!["dst".to_owned()];
        assert_eq!(
            javadoc_markdown_of_method(comment, &Unresolved, None, &[], &names, &[], false),
            "Same as {@snippet lang=java : src.get(a, 0, a.length)\n\n* **Parameters:**\n  * **dst** the array"
        );
    }

    /// A `<blockquote>` whose text starts on the next line is quoted, its
    /// paragraphs apart by a quoted blank line, and a `<li><p>` is a loose
    /// item with its lines indented.
    #[test]
    fn a_blockquote_in_block_layout_is_quoted_and_a_loose_item_is_indented() {
        let comment = "/**\n * Has:\n * <blockquote>\n *   <p> One\n *   {@link\n *   Name}. </p>\n *   <p> Two. </p>\n * </blockquote>\n * <h2> Items </h2>\n * <ul>\n *   <li><p> First\n *   line. </p></li>\n *   <li><p> Second. </p></li>\n * </ul>\n */";
        assert_eq!(
            markdown(comment),
            "Has:\n\n> One\n> `Name`.\n>\n> Two.\n\nItems\n-----\n\n* First\n  line.\n\n* Second."
        );
    }

    /// A `@throws` before the snippet keeps its name.
    #[test]
    fn a_throws_before_a_snippet_keeps_its_name() {
        let comment = "/**\n * Reads.\n * @throws LinkageError if {@snippet : x}\n * @throws Error if bad\n */";
        assert_eq!(
            javadoc_markdown_of_method(comment, &Unresolved, None, &[], &[], &[], false),
            "Reads.\n\n* **Throws:**\n  * **LinkageError** - if {@snippet : x}\n  * Error if bad"
        );
    }

    /// jsoup, which jdtls reads the HTML with, drops a `<?…>` as a bogus
    /// comment.
    #[test]
    fn a_question_mark_tag_is_dropped() {
        assert_eq!(
            markdown("/** A <code>List</code> of Class<?> values. */"),
            "A `List` of Class values."
        );
        assert_eq!(
            markdown("/** A {@code Class<?>} value. */"),
            "A `Class<?>` value."
        );
    }

    #[test]
    fn two_parameters_with_nothing_said_are_lists_of_their_own() {
        let names = vec!["in".to_owned(), "max".to_owned()];
        assert_eq!(
            javadoc_markdown_of_method("/** Reads. */", &Unresolved, None, &[], &names, &[], true),
            "Reads.\n\n* **Parameters:**\n  * **in**\n\n  <!-- -->\n\n  * **max**"
        );
    }

    #[test]
    fn text_after_a_closed_paragraph_starts_on_the_next_line() {
        assert_eq!(
            markdown(
                "/**\n * Intro.\n * <p>\n * Key with <code><b>abs:</b></code>,\n * use it.\n * </p>\n * E.g.:\n * <blockquote><code>a.attr(\"x\");</code></blockquote>\n */"
            ),
            "Intro.\n\n\nKey with **abs:**,\nuse it.\nE.g.: `a.attr(\"x\");`"
        );
    }

    #[test]
    fn code_keeps_the_spaces_it_starts_with() {
        assert_eq!(
            markdown("/** To {@code 0} to\n * {@link #length()}{@code  - 1}. */"),
            "To `0` to length()` - 1`."
        );
    }

    #[test]
    fn a_tag_with_attributes_is_the_tag() {
        assert_eq!(
            html_to_markdown("<p id=\"x\">One\ntwo <tt>three</tt>"),
            "One\ntwo `three`"
        );
    }

    #[test]
    fn a_quote_after_a_blank_line_has_no_line_of_its_own_and_its_links_are_words() {
        let comment = "/**\n * Is thus\n *\n * <blockquote><pre>\n * Pattern.{@link #compile compile}(\"a\");</pre></blockquote>\n */";
        assert_eq!(
            markdown(comment),
            "Is thus\n\n> ```\n>  Pattern.compile(\"a\");\n> ```"
        );
    }

    #[test]
    fn small_text_is_the_text() {
        assert_eq!(
            markdown("/** A (<small>HYPHEN-MINUS</small>). */"),
            "A (HYPHEN-MINUS)."
        );
    }

    #[test]
    fn a_blank_line_inside_a_paragraph_stays_and_a_heading_after_one_has_a_line_more() {
        let comment =
            "/**\n * <p> One\n * two.\n *\n * Three.\n *\n *\n * <h2>Names</h2>\n * Text.\n */";
        assert_eq!(
            markdown(comment),
            "One\ntwo.\n\nThree.\n\n\nNames\n-----\n\nText."
        );
    }

    #[test]
    fn a_br_is_a_hard_break_and_keeps_the_lines_of_its_paragraph() {
        let comment = "/**\n * Intro.\n * <p>\n * Pattern: <br>\n * 1. One<br>\n * 2. Two\n * wraps <br>\n * 3. Three\n */";
        assert_eq!(
            markdown(comment),
            "Intro.\n\n\nPattern:   \n\n1. One  \n\n2. Two\nwraps   \n\n3. Three"
        );
    }

    #[test]
    fn an_override_shows_its_own_names_with_what_the_overridden_says_at_their_places() {
        let comment =
            "/**\n * Visits.\n * @param node the node\n * @throws IOException on failure\n */";
        let names = [("n".to_owned(), "node".to_owned())];
        assert_eq!(
            javadoc_inherited(
                comment,
                &Unresolved,
                None,
                &names,
                &["IOException".to_owned()],
                false
            ),
            "Visits.\n\n* **Parameters:**\n  * **n** the node\n* **Throws:**\n  * **IOException** - on failure"
        );
    }
}

#[cfg(test)]
mod jdtls_link_tests {
    use super::*;

    /// A link of jsoup (a Maven project) to `javax.xml.xpath`, on the JDK
    /// at `/usr/lib/jvm/java-25-openjdk-amd64`.
    fn xpath(class: &str, line: u32) -> Option<String> {
        jdtls_jdk_link(
            "jsoup",
            true,
            "/usr/lib/jvm/java-25-openjdk-amd64",
            25,
            "java.xml",
            "javax.xml.xpath",
            &format!("{class}.java"),
            &format!("{class}.class"),
            line,
        )
    }

    /// What jdtls 1.63 answered for a hover of `XPathExpression` in jsoup.
    #[test]
    fn a_link_to_the_jdk_is_the_one_jdtls_writes() {
        let jdtls = |class: &str, line: u32| {
            format!(
                "jdt://contents/java.xml/javax.xml.xpath/{class}.java?=jsoup/%5C/usr%5C/lib%5C/jvm%5C/java-25-openjdk-amd64%5C/lib%5C/jrt-fs.jar%60java.xml=/javadoc_location=/https:%5C/%5C/docs.oracle.com%5C/en%5C/java%5C/javase%5C/25%5C/docs%5C/api%5C/=/=/maven.pomderived=/true=/%3Cjavax.xml.xpath%28{class}.class#{line}"
            )
        };
        for (class, line, length) in [
            ("XPathVariableResolver", 44, 329),
            ("XPathExpressionException", 35, 335),
            ("XPathFunctionResolver", 52, 329),
            ("XPathConstants", 38, 315),
            ("XPathExpression", 102, 318),
        ] {
            let link = xpath(class, line).unwrap();
            assert_eq!(link, jdtls(class, line));
            assert_eq!(link.len(), length);
        }
    }

    #[test]
    fn a_nested_class_is_its_own_class_file_in_its_top_level_classs_file() {
        let link = jdtls_jdk_link(
            "app",
            true,
            "/jdk",
            21,
            "java.base",
            "java.util",
            "Map.java",
            "Map$Entry.class",
            7,
        )
        .unwrap();
        assert!(
            link.starts_with("jdt://contents/java.base/java.util/Map.java?=app/"),
            "{link}"
        );
        assert!(link.ends_with("%3Cjava.util%28Map$Entry.class#7"), "{link}");
    }

    #[test]
    fn a_path_is_escaped_as_jdt_and_java_net_uri_escape_it() {
        let link = jdtls_jdk_link(
            "my app",
            true,
            "/opt/jdk (21)",
            21,
            "java.base",
            "java.util",
            "List.java",
            "List.class",
            1,
        )
        .unwrap();
        // A space is quoted; the memento's `\(` is quoted, its `(` then
        // escaped by cleanupURL, and `)` left.
        assert!(
            link.contains("=my%20app/%5C/opt%5C/jdk%20%5C%2821)%5C/lib"),
            "{link}"
        );
    }

    #[test]
    fn only_a_maven_project_on_a_jdk_11_or_later_is_known() {
        assert_eq!(
            jdtls_jdk_link(
                "app",
                false,
                "/jdk",
                21,
                "java.base",
                "java.util",
                "List.java",
                "List.class",
                1
            ),
            None
        );
        assert_eq!(
            jdtls_jdk_link(
                "app",
                true,
                "/jdk",
                8,
                "java.base",
                "java.util",
                "List.java",
                "List.class",
                1
            ),
            None
        );
    }

    /// Links whose jdtls links are 300 characters long.
    struct LongLinks;

    impl Resolve for LongLinks {
        fn link(&self, target: &str) -> Option<String> {
            Some(format!("<library>/{target}.java"))
        }

        fn value(&self, _target: &str) -> Option<(String, String)> {
            None
        }

        fn link_length(&self, _target: &str) -> Option<usize> {
            Some(300)
        }
    }

    #[test]
    fn a_column_is_as_wide_as_its_widest_cell_with_jdtlss_links() {
        let markdown = javadoc_markdown(
            "/** <table><tr><th>A</th><th>B</th></tr><tr><td>x</td><td>see {@link Foo}</td></tr></table> */",
            &LongLinks,
            None,
        );
        // ` see [Foo](<library>/Foo.java) `, its link 300 long.
        let separator = markdown
            .lines()
            .find(|line| line.starts_with("|-"))
            .unwrap();
        let widths: Vec<usize> = separator
            .trim_matches('|')
            .split('|')
            .map(str::len)
            .collect();
        assert_eq!(widths, vec![3, " see [Foo]() ".len() + 300]);
        assert!(!markdown.contains(LINK_WIDTH), "{markdown:?}");
        assert!(
            markdown.contains("| see [Foo](<library>/Foo.java) |"),
            "{markdown}"
        );
    }

    #[test]
    fn a_link_outside_a_table_has_no_mark() {
        let markdown = javadoc_markdown(
            "/** see {@link Foo}\n<table><tr><td>x</td></tr></table> */",
            &LongLinks,
            None,
        );
        assert!(!markdown.contains(LINK_WIDTH), "{markdown:?}");
        assert!(
            markdown.starts_with("see [Foo](<library>/Foo.java)"),
            "{markdown}"
        );
    }
}
