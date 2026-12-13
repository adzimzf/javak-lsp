//! A KDoc comment as the Kotlin LSP's hover shows it: Markdown, the tags
//! as sections (`**Params:**`), and every `[reference]` a link to the place
//! it names, as `file:///…#line,column` (both counted from 1).

use super::hover::Declaration;
use crate::feature::semantic::{Found, Snapshot};
use crate::parser::{Position, Syn};

/// One block tag: `@param name text`.
struct Tag {
    name: String,
    /// What follows the tag name, lines joined as written.
    text: String,
}

/// The lines of a comment without its markers: `/**`, `*/` and the `*`
/// (and one space) each line starts with.
fn body_lines(comment: &str) -> Vec<String> {
    let inner = comment
        .strip_prefix("/**")
        .unwrap_or(comment)
        .strip_suffix("*/")
        .unwrap_or(comment);
    inner
        .lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let without = trimmed.strip_prefix('*').unwrap_or(trimmed);
            without.strip_prefix(' ').unwrap_or(without).to_owned()
        })
        .collect()
}

/// The markdown of `comment`, the KDoc of `declaration`.
pub(super) fn markdown(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    comment: &str,
) -> String {
    let lines = body_lines(comment);
    let first_tag = lines
        .iter()
        .position(|line| tag_name(line).is_some())
        .unwrap_or(lines.len());
    let resolver = Resolver {
        snapshot,
        found,
        declaration,
    };
    let description = resolver.text(lines[..first_tag].join("\n").trim());
    let mut tags: Vec<Tag> = Vec::new();
    for line in &lines[first_tag..] {
        match tag_name(line) {
            Some((name, rest)) => tags.push(Tag {
                name,
                text: rest.to_owned(),
            }),
            None => {
                if let Some(last) = tags.last_mut() {
                    last.text.push('\n');
                    last.text.push_str(line);
                }
            }
        }
    }
    let with = |names: &[&str]| -> Vec<&Tag> {
        tags.iter()
            .filter(|tag| names.contains(&tag.name.as_str()))
            .collect()
    };
    let mut sections: Vec<String> = Vec::new();
    for tag in with(&["constructor"]) {
        sections.push(format!(
            "**Constructor:**\n\n{}",
            resolver.text(tag.text.trim())
        ));
    }
    for tag in with(&["receiver"]) {
        sections.push(format!(
            "**Receiver:**\n\n{}",
            resolver.text(tag.text.trim())
        ));
    }
    let entries = |names: &[&str], resolve: &dyn Fn(&str) -> Option<String>| -> Option<String> {
        let listed: Vec<String> = with(names)
            .into_iter()
            .map(|tag| {
                let trimmed = tag.text.trim_start();
                let (target, rest) = trimmed
                    .split_once(char::is_whitespace)
                    .unwrap_or((trimmed, ""));
                let label = match resolve(target) {
                    Some(href) => format!("[`{target}`]({href})"),
                    None => format!("`{target}`"),
                };
                let rest = rest.trim();
                if rest.is_empty() {
                    label
                } else {
                    format!("{label} – {}", resolver.text(rest))
                }
            })
            .collect();
        (!listed.is_empty()).then(|| listed.join("\n\n"))
    };
    if let Some(params) = entries(&["param"], &|name| resolver.parameter(name)) {
        sections.push(format!("**Params:**\n\n{params}"));
    }
    if let Some(properties) = entries(&["property"], &|name| resolver.property(name)) {
        sections.push(format!("**Properties:**\n\n{properties}"));
    }
    for tag in with(&["return"]) {
        sections.push(format!(
            "**Returns:**\n\n{}",
            resolver.text(tag.text.trim())
        ));
    }
    if let Some(thrown) = entries(&["throws", "exception"], &|name| resolver.reference(name)) {
        sections.push(format!("**Throws:**\n\n{thrown}"));
    }
    if let Some(seen) = entries(&["see"], &|name| resolver.reference(name)) {
        sections.push(format!("**See Also:**\n\n{seen}"));
    }
    // The Kotlin LSP says nothing of a `@sample`; it leaves a blank line
    // where the sample is the only tag.
    if !with(&["sample"]).is_empty() && sections.is_empty() {
        sections.push(String::new());
    }
    let mut text = description;
    for section in sections {
        if text.is_empty() && section.is_empty() {
            continue;
        }
        if !text.is_empty() || !section.is_empty() {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(&section);
        }
    }
    text
}

/// `("param", "name text")` of a line starting a block tag.
fn tag_name(line: &str) -> Option<(String, &str)> {
    let rest = line.trim_start().strip_prefix('@')?;
    let name: String = rest
        .chars()
        .take_while(|character| character.is_alphabetic())
        .collect();
    if name.is_empty() {
        return None;
    }
    Some((name.clone(), rest[name.len()..].trim_start()))
}

struct Resolver<'a, 'b> {
    snapshot: &'a Snapshot,
    found: &'a Found<'b>,
    declaration: &'a Declaration<'a>,
}

impl Resolver<'_, '_> {
    /// `file:///…#line,column` of a place, counted from 1.
    fn href(&self, uri: &str, at: Position) -> String {
        format!("{uri}#{},{}", at.line + 1, at.column + 1)
    }

    /// The name of a value parameter or type parameter of the declaration.
    fn parameter(&self, name: &str) -> Option<String> {
        let node = self.declaration.node;
        let named = |candidate: &&Syn| {
            candidate
                .first("identifier")
                .is_some_and(|identifier| identifier.text == name)
        };
        let declared: Option<&Syn> = node
            .first("function_value_parameters")
            .and_then(|parameters| parameters.all("parameter").find(named))
            .or_else(|| {
                node.first("primary_constructor")
                    .and_then(|constructor| constructor.first("class_parameters"))
                    .and_then(|parameters| parameters.all("class_parameter").find(named))
            })
            .or_else(|| {
                node.first("type_parameters")
                    .and_then(|parameters| parameters.all("type_parameter").find(named))
            })
            .or_else(|| node.all("parameter").find(named));
        let identifier = declared?.first("identifier")?;
        Some(self.href(self.found.file.uri.as_str(), self.shifted(identifier.start)))
    }

    /// A place of the declaration's own tree, in the file.
    fn shifted(&self, at: Position) -> Position {
        Position {
            line: at.line + self.declaration.line_shift,
            column: at.column,
        }
    }

    /// A property of the class a `@property` tag documents: a constructor
    /// parameter declared `val` or `var`, or one of the body.
    fn property(&self, name: &str) -> Option<String> {
        let node = self.declaration.node;
        let parameter = node
            .first("primary_constructor")
            .and_then(|constructor| constructor.first("class_parameters"))
            .and_then(|parameters| {
                parameters.all("class_parameter").find(|candidate| {
                    (candidate.first("val").is_some() || candidate.first("var").is_some())
                        && candidate
                            .first("identifier")
                            .is_some_and(|identifier| identifier.text == name)
                })
            })?;
        let identifier = parameter.first("identifier")?;
        Some(self.href(self.found.file.uri.as_str(), self.shifted(identifier.start)))
    }

    /// Where a name written in a reference leads, from the declaration.
    fn reference(&self, target: &str) -> Option<String> {
        let target = target.trim().trim_matches('`');
        if target.is_empty() {
            return None;
        }
        if let Some(href) = self.parameter(target) {
            return Some(href);
        }
        let file = self.found.file;
        let place = |found: &Found<'_>| self.href(found.file.uri.as_str(), found.name.start);
        // A member of the type around, or a name in scope there.
        if !target.contains('.')
            && let Some(owner) = self.snapshot.enclosing(file, self.found.node.start)
            && let Some(member) = self.snapshot.member(&owner, target, None)
        {
            return Some(place(&member));
        }
        if let Some(declared) = self.snapshot.type_named(target, file) {
            return Some(place(&declared));
        }
        if !target.contains('.')
            && let Some(named) = self
                .snapshot
                .name_in_scope(target, file, self.found.node.start)
        {
            return Some(place(&named));
        }
        // `Type.member`, `package.function`.
        let (qualifier, last) = target.rsplit_once('.')?;
        if let Some(owner) = self.snapshot.type_named(qualifier, file)
            && let Some(member) = self.snapshot.member(&owner, last, None)
        {
            return Some(place(&member));
        }
        let package = qualifier;
        self.snapshot
            .top_level_function_in(package, last, file)
            .map(|function| place(&function))
    }

    /// `text` with each `[reference]` a link, or code where it names nothing.
    fn text(&self, text: &str) -> String {
        let mut result = String::new();
        let mut fenced = false;
        for (index, line) in text.split('\n').enumerate() {
            if index > 0 {
                result.push('\n');
            }
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
            }
            let indented = line.starts_with("    ");
            if fenced || indented {
                result.push_str(line);
            } else {
                result.push_str(&self.line(line));
            }
        }
        result
    }

    fn line(&self, line: &str) -> String {
        let characters: Vec<char> = line.chars().collect();
        let mut result = String::new();
        let mut index = 0;
        while index < characters.len() {
            let character = characters[index];
            if character == '`' {
                // An inline code span stays as written.
                let end = characters[index + 1..]
                    .iter()
                    .position(|next| *next == '`')
                    .map(|at| index + 1 + at);
                let end = end.unwrap_or(characters.len() - 1);
                result.extend(&characters[index..=end]);
                index = end + 1;
                continue;
            }
            if character == '[' {
                let close = characters[index + 1..]
                    .iter()
                    .position(|next| *next == ']')
                    .map(|at| index + 1 + at);
                if let Some(close) = close {
                    let label: String = characters[index + 1..close].iter().collect();
                    let after = characters.get(close + 1);
                    let is_reference = !label.is_empty()
                        && label
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '`' | '$'));
                    if after == Some(&'(') || !is_reference {
                        result.extend(&characters[index..=close]);
                        index = close + 1;
                        continue;
                    }
                    // `[label][target]`.
                    let (shown, target, consumed) = if after == Some(&'[') {
                        let end = characters[close + 2..]
                            .iter()
                            .position(|next| *next == ']')
                            .map(|at| close + 2 + at);
                        match end {
                            Some(end) => (
                                label.clone(),
                                characters[close + 2..end].iter().collect::<String>(),
                                end + 1,
                            ),
                            None => (label.clone(), label.clone(), close + 1),
                        }
                    } else {
                        (label.clone(), label.clone(), close + 1)
                    };
                    match self.reference(&target) {
                        Some(href) => result.push_str(&format!("[{shown}]({href})")),
                        None => result.push_str(shown.trim_matches('`')),
                    }
                    index = consumed;
                    continue;
                }
            }
            result.push(character);
            index += 1;
        }
        result
    }
}
