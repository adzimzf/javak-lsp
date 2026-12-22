//! Javadoc as Markdown, the way jdtls renders it for a hover or a
//! completion item: the text with its `*` margins gone and its HTML as
//! Markdown (line breaks kept, as jdtls's converter keeps them), inline
//! tags as code, links or plain text, and the block tags (`@param`,
//! `@return`, …) as lists under a heading each.
//!
//! A `{@link}` is a link only where its target exists, and a `{@value}`
//! shows the constant's value: what the code says is asked of a
//! [`Resolve`].

mod html;
#[cfg(test)]
mod inherited_hover_tests;
mod inline;
#[cfg(test)]
mod jdtls_link_tests;
mod link;
mod tables;
#[cfg(test)]
mod tests;
use html::html_to_markdown;
use inline::{BACKTICK, ESCAPED_STAR, KEPT_BACKSLASH, STAR, inline_tags, shielded_code_markup};
pub use link::jdtls_jdk_link;
#[cfg(test)]
use tables::LINK_WIDTH;
use tables::laid_out_tables;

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

/// The exceptions `comment` documents with `@throws` (`@exception`), as
/// written.
pub fn thrown_names(comment: &str) -> Vec<String> {
    let (_, tags) = javadoc_parts(comment);
    tags.into_iter()
        .filter(|(tag, _)| tag == "throws" || tag == "exception")
        .filter_map(|(_, text)| text.split_whitespace().next().map(str::to_owned))
        .collect()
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
    let links = link_brackets(markdown);
    // Where in the text the line being read begins, in characters.
    let mut line_start = 0;
    for (index, line) in markdown.split('\n').enumerate() {
        let start = line_start;
        line_start += line.chars().count() + 1;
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
        // A line indented by eight spaces or more is a `<pre>` block's code:
        // its brackets are code's own.
        let preformatted = line.starts_with("        ");
        for (at, &character) in characters.iter().enumerate() {
            match character {
                '`' => in_code = !in_code,
                '\\' | '*' if !in_code => out.push('\\'),
                // A bracket of the text that no link owns is escaped.
                '[' | ']'
                    if !in_code
                        && !preformatted
                        && !links.contains(&(start + at))
                        && !(at > 0 && characters[at - 1] == KEPT_BACKSLASH) =>
                {
                    out.push('\\')
                }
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

/// The positions (in characters) of the brackets that open and close a
/// Markdown link, `[label](target)`, outside code: the rest of the brackets
/// are the text's own. A bracket the converter wrote escaped (after
/// [`KEPT_BACKSLASH`]) is no link's.
fn link_brackets(markdown: &str) -> std::collections::HashSet<usize> {
    let characters: Vec<char> = markdown.chars().collect();
    let mut links = std::collections::HashSet::new();
    let mut open: Vec<usize> = Vec::new();
    let mut in_code = false;
    for (at, &character) in characters.iter().enumerate() {
        let kept = at > 0 && characters[at - 1] == KEPT_BACKSLASH;
        match character {
            '`' => in_code = !in_code,
            '[' if !in_code && !kept => open.push(at),
            ']' if !in_code && !kept => {
                if let Some(start) = open.pop()
                    && characters.get(at + 1) == Some(&'(')
                {
                    links.insert(start);
                    links.insert(at);
                }
            }
            _ => {}
        }
    }
    links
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
    // The lines of a `<pre>` with no `*` keep their indentation, as JDT
    // keeps it: it only drops what comes before a `*`.
    let mut pre_depth = 0i32;
    let lines: Vec<&str> = body
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let kept = if pre_depth > 0 && !trimmed.starts_with('*') {
                line
            } else {
                // The space after the `*` is the text's, as JDT keeps it.
                trimmed.strip_prefix('*').unwrap_or(trimmed)
            };
            pre_depth += line.matches("<pre").count() as i32 - line.matches("</pre").count() as i32;
            pre_depth = pre_depth.max(0);
            kept.trim_end()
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
