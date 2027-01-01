//! A KDoc comment as the Kotlin LSP's hover shows it: Markdown, the tags
//! as sections (`**Params:**`), and every `[reference]` a link to the place
//! it names, as `file:///…#line,column` (both counted from 1).

use super::hover::{Declaration, declaration_at, modifiers_with};
use super::overloads::parameter_types;
use crate::feature::semantic::{
    FileView, Found, Snapshot, across_cores, is_type_declaration, path_to, type_of_node,
};
use crate::indexer::kotlin::extension_key;
use crate::parser::kotlin::raw_tree;
use crate::parser::{Position, Syn};
use tower_lsp::lsp_types::Url;

/// One block tag: `@param name text`.
struct Tag {
    name: String,
    /// What follows the tag name, lines joined as written.
    text: String,
}

/// The lines of a comment without its markers: `/**`, `*/` and the `*`
/// (and one space) each line starts with. The code lines of a ``` or ~~~
/// fence lose their common indent (see [`fenced_code`]).
fn body_lines(comment: &str) -> Vec<String> {
    let inner = comment
        .strip_prefix("/**")
        .unwrap_or(comment)
        .strip_suffix("*/")
        .unwrap_or(comment);
    let mut lines: Vec<String> = Vec::new();
    let mut previous_blank = true;
    let mut code = false;
    // The open fence: its character, its length and the index in `lines` of
    // its first code line. Its code lines are stored as written until it
    // closes.
    let mut fence: Option<(char, usize, usize)> = None;
    for line in inner.lines() {
        let trimmed = line.trim_start();
        let without = trimmed.strip_prefix('*').unwrap_or(trimmed);
        let indent = without.len() - without.trim_start().len();
        // A line that goes on from the one above loses a small indent
        // and keeps a large one whole; after a blank line the space
        // after the star is all that goes.
        if without.trim().is_empty() {
            code = false;
        } else if previous_blank {
            code = indent >= 4;
        }
        match fence {
            Some((character, length, start)) => {
                if closes_fence(without, character, length) {
                    fenced_code(&mut lines[start..]);
                    lines.push(fence_line(without, indent));
                    fence = None;
                } else {
                    lines.push(without.to_owned());
                }
            }
            None => match fence_opening(without).filter(|_| !code) {
                Some((character, length)) => {
                    lines.push(fence_line(without, indent));
                    fence = Some((character, length, lines.len()));
                }
                None => {
                    let text = if previous_blank
                        || code
                        || (trimmed.starts_with('*') && without.trim().is_empty())
                    {
                        without.strip_prefix(' ').unwrap_or(without)
                    } else if indent <= 3 {
                        without.trim_start()
                    } else {
                        without
                    };
                    lines.push(text.to_owned());
                }
            },
        }
        previous_blank = without.trim().is_empty();
    }
    if let Some((_, _, start)) = fence {
        fenced_code(&mut lines[start..]);
    }
    lines
}

/// The character and length of the ``` or ~~~ fence that opens on `text`
/// (at least 3 of them; a backtick fence has no other backtick on its line).
fn fence_opening(text: &str) -> Option<(char, usize)> {
    let text = text.trim_start();
    let character = text.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let length = text.chars().take_while(|c| *c == character).count();
    let backtick_after = character == '`' && text[length..].contains('`');
    (length >= 3 && !backtick_after).then_some((character, length))
}

/// Whether `text` closes a fence of `length` `character`s: that run and
/// nothing else, with spaces around it allowed.
fn closes_fence(text: &str, character: char, length: usize) -> bool {
    let text = text.trim();
    text.len() == length && text.chars().all(|c| c == character)
}

/// A fence line as it is kept: an indent of 3 spaces or less goes, a deeper
/// indent stays whole.
fn fence_line(without: &str, indent: usize) -> String {
    if indent <= 3 {
        without.trim_start().to_owned()
    } else {
        without.to_owned()
    }
}

/// The code lines of one fence, trimmed in place. The smallest indent of the
/// non-blank lines goes from each non-blank line. When every line that is
/// not empty starts with 4 spaces or a tab, 4 spaces are added back to each
/// non-blank line. A blank line becomes empty.
fn fenced_code(block: &mut [String]) {
    let common = block
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.chars().take_while(|c| *c == ' ' || *c == '\t').count())
        .min()
        .unwrap_or(0);
    let deeper = block
        .iter()
        .filter(|line| !line.is_empty())
        .all(|line| line.starts_with("    ") || line.starts_with('\t'));
    for line in block.iter_mut() {
        *line = if line.trim().is_empty() {
            String::new()
        } else if deeper {
            format!("    {}", &line[common..])
        } else {
            line[common..].to_owned()
        };
    }
}

/// The types around a declaration, outermost first: two classes of a file
/// may each declare a `MAX_VALUE`.
fn owners(file: &FileView, at: Position) -> Vec<String> {
    path_to(&file.tree, at)
        .into_iter()
        .filter(|node| is_type_declaration(node))
        .filter_map(|node| node.child("name").map(|name| name.text.clone()))
        .collect()
}

/// Whether a declaration is written with the `expect` modifier.
fn is_expect(declaration: &Syn) -> bool {
    modifiers_with(declaration, &[], true)
        .words
        .iter()
        .any(|word| word == "expect")
}

/// The `expect` declaration that the `actual` `found` matches, as its
/// file, its node and the place of its name. The same package, kind, name,
/// owners, receiver and value parameter types must match (see
/// `spec/expect-actual-matching.md`). The file and its name do not matter:
/// the search covers every library file that declares the name (a top-level
/// declaration) or its outermost type (a member), in any source set.
/// The parameter types are compared on the raw tree (`raw_tree`): the indexed
/// tree lowers `function_value_parameters` to `formal_parameters`, where
/// [`parameter_types`] finds nothing. The result is the raw declaration.
pub(super) fn expect_declaration<'a>(
    snapshot: &'a Snapshot,
    found: &Found<'_>,
) -> Option<(&'a FileView, Syn, Position)> {
    let libraries = snapshot.libraries()?;
    let package = snapshot.package(found.file)?;
    let name = found.name.text.as_str();
    let kind = found.node.kind.as_str();
    let own_owners = owners(found.file, found.name.start);
    let receiver = found
        .node
        .child("receiver")
        .map(|receiver| type_of_node(receiver).name);
    let candidates = match own_owners.first() {
        Some(outermost) => libraries.declaring(outermost),
        None if is_type_declaration(found.node) => libraries.declaring(name),
        None if kind == "method_declaration" => match &receiver {
            Some(written) => {
                let mut files = libraries.declaring_function(&extension_key(written, name));
                files.extend(libraries.declaring_function(&extension_key("*", name)));
                files
            }
            None => libraries.declaring_function(name),
        },
        None => return None,
    };
    let wanted = raw_declaration(&found.file.text, found.name.start)
        .map(|raw| parameter_types(&raw))
        .unwrap_or_default();
    candidates
        .into_iter()
        .filter(|candidate| candidate.package == package)
        .find_map(|candidate| {
            let file = snapshot.library_file(&candidate)?;
            file.tree
                .walk()
                .into_iter()
                .filter(|node| node.kind == kind)
                .find_map(|node| {
                    let declared = node.child("name").or_else(|| {
                        node.all("variable_declarator")
                            .find_map(|declarator| declarator.child("name"))
                    })?;
                    let same = declared.text == name
                        && is_expect(node)
                        && owners(file, declared.start) == own_owners
                        && node.child("receiver").map(|receiver| type_of_node(receiver).name)
                            == receiver;
                    if !same {
                        return None;
                    }
                    let raw = raw_declaration(&file.text, declared.start)?;
                    (parameter_types(&raw) == wanted).then_some((file, raw, declared.start))
                })
        })
}

/// The declaration at `at` of `text`, read with the raw grammar (see
/// [`expect_declaration`]).
fn raw_declaration(text: &str, at: Position) -> Option<Syn> {
    let raw = raw_tree(text)?;
    declaration_at(&raw, at).map(|declaration| declaration.node.clone())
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
    // `@param [name]` names the parameter as `@param name` does.
    fn named<'a>(names: &[&str], target: &'a str) -> &'a str {
        match names {
            ["param"] | ["property"] => target
                .strip_prefix('[')
                .and_then(|inner| inner.strip_suffix(']'))
                .unwrap_or(target),
            _ => target,
        }
    }
    // `@param <H>` (a type parameter written with its brackets, and no name)
    // is no parameter name: the Kotlin LSP lists none of it.
    let names_a_parameter = |names: &[&str], target: &str| match names {
        ["param"] => is_identifier(target),
        _ => true,
    };
    let entries = |names: &[&str],
                   keep: &dyn Fn(&str) -> bool,
                   resolve: &dyn Fn(&str) -> Option<String>|
     -> Option<String> {
        let listed: Vec<String> = with(names)
            .into_iter()
            .filter(|tag| {
                let target = named(names, tag.text.split_whitespace().next().unwrap_or_default());
                names_a_parameter(names, target) && keep(target)
            })
            .map(|tag| {
                let trimmed = tag.text.trim_start();
                let (target, rest) = trimmed
                    .split_once(char::is_whitespace)
                    .unwrap_or((trimmed, ""));
                let target = named(names, target);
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
    // A `@param` of a type parameter is listed apart from the values.
    let is_type_parameter = |name: &str| resolver.type_parameter(name);
    if let Some(params) = entries(&["param"], &|name| !is_type_parameter(name), &|name| {
        resolver.parameter(name)
    }) {
        sections.push(format!("**Params:**\n\n{params}"));
    }
    if let Some(params) = entries(&["param"], &|name| is_type_parameter(name), &|name| {
        resolver.parameter(name)
    }) {
        sections.push(format!("**Type parameters:**\n\n{params}"));
    }
    if let Some(properties) = entries(&["property"], &|_| true, &|name| resolver.property(name)) {
        sections.push(format!("**Properties:**\n\n{properties}"));
    }
    for tag in with(&["return"]) {
        sections.push(format!(
            "**Returns:**\n\n{}",
            resolver.text(tag.text.trim())
        ));
    }
    if let Some(thrown) = entries(&["throws", "exception"], &|_| true, &|name| {
        resolver.reference(name)
    }) {
        sections.push(format!("**Throws:**\n\n{thrown}"));
    }
    if let Some(seen) = entries(&["see"], &|_| true, &|name| resolver.reference(name)) {
        sections.push(format!("**See Also:**\n\n{seen}"));
    }
    // The Kotlin LSP says nothing of a `@sample`; it leaves a blank line
    // where the sample is the only tag.
    // A `@sample` straight under the text (no blank line) leaves one
    // line break, not a blank line.
    let sample_only = !with(&["sample"]).is_empty() && sections.is_empty();
    let sample_under_text = sample_only && first_tag > 0 && !lines[first_tag - 1].trim().is_empty();
    if sample_only && !sample_under_text {
        sections.push(String::new());
    }
    // A blank line left above the closing `*/` is kept.
    let ends_blank = lines.len() >= 2 && lines[lines.len() - 2].trim().is_empty();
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
    if sample_under_text && !text.is_empty() {
        text.push('\n');
    }
    if ends_blank && !text.is_empty() {
        text.push('\n');
    }
    text
}

/// The text of the `@tag name` entry (`param` or `property`) of `comment`,
/// the KDoc of `declaration`, as Markdown: what hover shows of `name`.
pub(super) fn tag_text(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    comment: &str,
    wanted: &str,
    name: &str,
) -> Option<String> {
    let lines = body_lines(comment);
    let mut text: Option<String> = None;
    for line in &lines {
        match tag_name(line) {
            Some((tag, rest)) => {
                if text.is_some() {
                    break;
                }
                let (target, rest) = rest.split_once(char::is_whitespace).unwrap_or((rest, ""));
                if tag == wanted && target == name {
                    text = Some(rest.to_owned());
                }
            }
            None => {
                if let Some(text) = &mut text {
                    text.push('\n');
                    text.push_str(line);
                }
            }
        }
    }
    let resolver = Resolver {
        snapshot,
        found,
        declaration,
    };
    Some(resolver.text(text?.trim())).filter(|text| !text.is_empty())
}

/// Whether `target` is a name a `@param` can give: an identifier, with or
/// without backticks. `<H>` is not one.
fn is_identifier(target: &str) -> bool {
    let name = target
        .strip_prefix('`')
        .and_then(|inner| inner.strip_suffix('`'))
        .unwrap_or(target);
    let mut characters = name.chars();
    characters
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_')
        && characters.all(|character| character.is_alphanumeric() || character == '_')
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

/// Whether `a` and `b` are files of the same library: the folder of a
/// library file is `<artifact>-<version>…-<fingerprint>`, and its sources,
/// its decompiled classes and its stubs share the artifact.
fn same_library(a: &crate::feature::semantic::FileView, b: &crate::feature::semantic::FileView) -> bool {
    fn artifact(file: &crate::feature::semantic::FileView) -> Option<&str> {
        if !file.library {
            return None;
        }
        let path = file.uri.path();
        path.split('/').find_map(|folder| {
            let (_, fingerprint) = folder.rsplit_once('-')?;
            if fingerprint.len() != 16 || !fingerprint.chars().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let bytes = folder.as_bytes();
            let version = (0..bytes.len().saturating_sub(1))
                .find(|&at| bytes[at] == b'-' && bytes[at + 1].is_ascii_digit())
                .unwrap_or(folder.len());
            Some(&folder[..version])
        })
    }
    matches!((artifact(a), artifact(b)), (Some(x), Some(y)) if x == y)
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

    /// Where a declaration is, as the Kotlin LSP links it: a library
    /// declaration in the platform's sources (`jvmMain`) is linked where
    /// the common sources declare it (`commonMain`), when they do.
    fn expected_place(&self, found: &Found<'_>) -> String {
        let own = self.href(found.file.uri.as_str(), found.name.start);
        let uri = found.file.uri.as_str();
        if !found.file.library || !uri.contains("/jvmMain/") {
            return own;
        }
        // The `expect` of the `actual`, in any source set and file name.
        if let Some((expect, _, at)) = expect_declaration(self.snapshot, found) {
            return self.href(expect.uri.as_str(), at);
        }
        // The platform file may carry a `JVM` suffix (`CharJVM.kt` holds
        // the actuals of `Char.kt`).
        let common_uri = uri.replace("/jvmMain/", "/commonMain/");
        let without_suffix = common_uri
            .strip_suffix("JVM.kt")
            .map(|stem| format!("{stem}.kt"));
        let Some((common, file)) = std::iter::once(common_uri)
            .chain(without_suffix)
            .filter_map(|candidate| tower_lsp::lsp_types::Url::parse(&candidate).ok())
            .find_map(|candidate| {
                let file = self.snapshot.read_library_at(&candidate)?;
                Some((candidate, file))
            })
        else {
            return own;
        };
        let wanted = &found.name.text;
        let kind = &found.node.kind;
        let own_owners = owners(found.file, found.name.start);
        file.tree
            .walk()
            .into_iter()
            .filter(|node| &node.kind == kind)
            .filter_map(|node| {
                node.child("name")
                    .or_else(|| {
                        node.all("variable_declarator")
                            .find_map(|declarator| declarator.child("name"))
                    })
                    .filter(|name| &name.text == wanted)
            })
            .find(|name| owners(file, name.start) == own_owners)
            .map_or(own, |name| self.href(common.as_str(), name.start))
    }

    /// Whether `name` is a type parameter of the declaration.
    fn type_parameter(&self, name: &str) -> bool {
        self.declaration
            .node
            .first("type_parameters")
            .is_some_and(|parameters| {
                parameters.all("type_parameter").any(|candidate| {
                    candidate
                        .first("identifier")
                        .is_some_and(|identifier| identifier.text == name)
                })
            })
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
        let in_body = node.first("class_body").and_then(|body| {
            body.children
                .iter()
                .filter(|member| member.kind == "property_declaration")
                .filter_map(|member| member.first("variable_declaration"))
                .filter_map(|declared| declared.first("identifier"))
                .find(|identifier| identifier.text == name)
        });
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
            })
            .and_then(|parameter| parameter.first("identifier"));
        let identifier = parameter.or(in_body)?;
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
        // A Java declaration is named, not linked to; so is any library
        // declaration in the KDoc of the workspace's own code (the Kotlin
        // LSP leaves `[Either]`, `[Comparable.compareTo]` plain there) and
        // in the KDoc of another library (`[Iterable.filter]` in the KDoc
        // of `kotlin-compiler-embeddable`). A library declaration's own
        // KDoc links as usual.
        let place = |found: &Found<'_>| {
            if found.file.language == crate::language::Language::Java
                || (found.file.library && !same_library(file, found.file))
            {
                return None;
            }
            Some(self.expected_place(found))
        };
        resolve_target(
            self.snapshot,
            file,
            self.found.node.start,
            self.found.node.child("receiver"),
            target,
        )
        .and_then(|found| place(&found))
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
                    let name_like = !label.is_empty()
                        && label
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '`' | '$'));
                    // `[label][target]` with a label of several words, as in
                    // `[detailed description][Throwable]`. When the target
                    // names nothing, only the label is shown. Otherwise the
                    // label stays as written and the target is read below as
                    // a reference of its own, as before.
                    if after == Some(&'[') && !name_like && !label.is_empty() {
                        let end = characters[close + 2..]
                            .iter()
                            .position(|next| *next == ']')
                            .map(|at| close + 2 + at);
                        if let Some(end) = end {
                            let target: String = characters[close + 2..end].iter().collect();
                            if self.reference(&target).is_none() {
                                result.push_str(label.trim_matches('`'));
                                index = end + 1;
                                continue;
                            }
                        }
                        result.extend(&characters[index..=close]);
                        index = close + 1;
                        continue;
                    }
                    if after == Some(&'(') || !name_like {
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

/// The declaration that a name written in a KDoc link means, seen from
/// `file` at `at`: a member of the type around, an extension property of
/// `receiver`, a type, a top-level function, a name in scope, `Type.member`
/// or `Type.extension`.
fn resolve_target<'a>(
    snapshot: &'a Snapshot,
    file: &'a FileView,
    at: Position,
    receiver: Option<&Syn>,
    target: &str,
) -> Option<Found<'a>> {
    // A member of the type around, or of `Any` every type extends (an
    // interface names no `Any` above it), or a name in scope there.
    if !target.contains('.')
        && let Some(owner) = snapshot.enclosing(file, at)
        && let Some(member) = snapshot.member(&owner, target, None).or_else(|| {
            let any = snapshot.type_named("Any", file)?;
            snapshot.member(&any, target, None)
        })
    {
        return Some(member);
    }
    // An extension property of the type the documented function extends
    // (`[category]` in the KDoc of `Char.isLowerCase`).
    if !target.contains('.')
        && let Some(receiver) = receiver.map(type_of_node)
        && let Some(property) = snapshot.extension_property(&receiver, target, file)
    {
        return Some(property);
    }
    if let Some(declared) = snapshot.type_named(target, file) {
        return Some(declared);
    }
    if !target.contains('.')
        && let Some(package) = snapshot.package(file)
        && let Some(function) = snapshot.top_level_function_in(&package, target, file)
    {
        return Some(function);
    }
    if !target.contains('.')
        && let Some(named) = snapshot.name_in_scope(target, file, at)
    {
        return Some(named);
    }
    // `Type.member`, `package.function`.
    let (qualifier, last) = target.rsplit_once('.')?;
    if let Some(owner) = snapshot.type_named(qualifier, file) {
        // What every type has from `Any`.
        let inherited = snapshot.member(&owner, last, None).or_else(|| {
            let any = snapshot.type_named("Any", file)?;
            snapshot.member(&any, last, None)
        });
        if let Some(member) = inherited {
            return Some(member);
        }
    }
    // `Type.extension`: an extension function of that type.
    if let Some(extension) = snapshot.extension_function(qualifier, last, file) {
        return Some(extension);
    }
    snapshot.top_level_function_in(qualifier, last, file)
}

/// The places where KDoc comments of the workspace's Kotlin files link to
/// `declaration`: each `[Name]`, `[label][Name]` or `[a.Name]` that names it,
/// at the name. Only files that hold the name are read.
pub(super) fn link_uses<'a>(
    snapshot: &'a Snapshot,
    declaration: &Found<'_>,
) -> Vec<(&'a Url, Position)> {
    let name = declaration.name.text.as_str();
    let wanted = (&declaration.file.uri, declaration.selection());
    let files: Vec<&'a FileView> = snapshot
        .files
        .iter()
        .filter(|file| {
            !file.library
                && file.language == crate::language::Language::Kotlin
                && file.text.contains(name)
        })
        .collect();
    across_cores(&files, |file| {
        let mut places = Vec::new();
        for comment in file.tree.walk() {
            if !matches!(comment.kind.as_str(), "block_comment" | "multiline_comment")
                || !comment.text.starts_with("/**")
                || !comment.text.contains(name)
            {
                continue;
            }
            for (target, offset) in link_targets(&comment.text) {
                // The last segment of `a.Name` is the name it links to.
                let last = target.rfind('.').map_or(0, |dot| dot + 1);
                if &target[last..] != name {
                    continue;
                }
                let Some(found) = resolve_target(snapshot, file, comment.start, None, &target)
                else {
                    continue;
                };
                if (&found.file.uri, found.selection()) == wanted {
                    let at = position_in(comment.start, &comment.text, offset + last);
                    places.push((&file.uri, at));
                }
            }
        }
        places
    })
}

/// The targets of the links in a KDoc comment, each with its byte offset in
/// `comment`: `[Name]`, `[label][Name]`, `[a.Name]`. Code (fenced, indented
/// or in backticks) and inline links `[text](url)` are skipped, as
/// `Resolver::text` skips them.
fn link_targets(comment: &str) -> Vec<(String, usize)> {
    let mut targets = Vec::new();
    let mut fenced = false;
    let mut line_start = 0;
    for line in comment.split('\n') {
        let content_start = line_start + body_offset(line);
        line_start += line.len() + 1;
        let content = &comment[content_start..line_start - 1];
        if content.trim_start().starts_with("```") {
            fenced = !fenced;
            continue;
        }
        if fenced || content.starts_with("    ") {
            continue;
        }
        let mut index = 0;
        while index < content.len() {
            match content.as_bytes()[index] {
                b'`' => {
                    index = match content[index + 1..].find('`') {
                        Some(at) => index + 1 + at + 1,
                        None => content.len(),
                    };
                }
                b'[' => {
                    let Some(close) = content[index + 1..].find(']').map(|at| index + 1 + at)
                    else {
                        break;
                    };
                    let label = &content[index + 1..close];
                    let name_like = !label.is_empty()
                        && label
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '`' | '$'));
                    match content.as_bytes().get(close + 1) {
                        Some(b'[') => {
                            let Some(end) = content[close + 2..].find(']').map(|at| close + 2 + at)
                            else {
                                break;
                            };
                            push_target(&mut targets, &content[close + 2..end], content_start + close + 2);
                            index = end + 1;
                        }
                        Some(b'(') => index = close + 1,
                        _ => {
                            if name_like {
                                push_target(&mut targets, label, content_start + index + 1);
                            }
                            index = close + 1;
                        }
                    }
                }
                _ => index += 1,
            }
        }
    }
    targets
}

/// Adds `raw` as a link target at byte `at` of the comment, without the
/// spaces and backticks around it.
fn push_target(targets: &mut Vec<(String, usize)>, raw: &str, at: usize) {
    let trimmed = raw.trim_matches(|c: char| c == '`' || c.is_whitespace());
    if let Some(leading) = raw.find(trimmed).filter(|_| !trimmed.is_empty()) {
        targets.push((trimmed.to_owned(), at + leading));
    }
}

/// The byte where the text of a comment line starts, after the indent, the
/// `/**` or the star, and one space.
fn body_offset(line: &str) -> usize {
    let mut rest = line.trim_start();
    let mut offset = line.len() - rest.len();
    for marker in ["/**", "*"] {
        if let Some(after) = rest.strip_prefix(marker) {
            offset += marker.len();
            rest = after;
            break;
        }
    }
    if rest.starts_with(' ') {
        offset += 1;
    }
    offset
}

/// The place of the byte `offset` of `text`, a comment that starts at
/// `start`. Columns count UTF-16 units, as the LSP does.
fn position_in(start: Position, text: &str, offset: usize) -> Position {
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
    let line = start.line + before.matches('\n').count() as u32;
    let base = if line_start == 0 { start.column } else { 0 };
    Position {
        line,
        column: base + before[line_start..].encode_utf16().count() as u32,
    }
}

#[cfg(test)]
mod tests {
    use super::{Found, Snapshot, expect_declaration};
    use crate::indexer::library::{Libraries, tests::jar_named};
    use crate::parser::{Position, Syn};
    use std::sync::Arc;

    /// A snapshot reading the library sources `files`, in one jar.
    fn snapshot_over(files: &[(&str, &str)]) -> (tempfile::TempDir, Snapshot) {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let jar = jar_named(
            directory.path(),
            "kotlinx-coroutines-core-1.8.1-sources.jar",
            files,
        );
        let libraries = Libraries::extracting_into(directory.path().join("sources"));
        libraries.replace(&[jar]);
        let snapshot = Snapshot::new(Vec::new()).reading(Some(Arc::new(libraries)));
        (directory, snapshot)
    }

    /// The `actual` top-level function `name` of the library file at `entry`.
    fn actual<'a>(snapshot: &'a Snapshot, entry: &str, name: &str, receiver: bool) -> Found<'a> {
        let libraries = snapshot.libraries().expect("the libraries");
        let file = libraries
            .declaring_function(name)
            .into_iter()
            .chain(libraries.declaring_function(&format!("CoroutineContext.{name}")))
            .find(|file| file.entry == entry)
            .expect("the jvm file declares the function");
        let view = snapshot.library_file(&file).expect("read");
        let node: &Syn = view
            .tree
            .children
            .iter()
            .filter(|node| node.kind == "method_declaration")
            .filter(|node| node.child("receiver").is_some() == receiver)
            .find(|node| node.child("name").is_some_and(|named| named.text == name))
            .expect("the function");
        Found {
            file: view,
            node,
            name: node.child("name").expect("a name"),
            bindings: Default::default(),
        }
    }

    /// The body lines of a comment whose lines are `lines`, each written
    /// after the star (`" one"` has one space after the star).
    fn kdoc_body(lines: &[&str]) -> Vec<String> {
        let comment: String = lines.iter().map(|line| format!(" *{line}\n")).collect();
        super::body_lines(&format!("/**{comment}*/"))
    }

    #[test]
    fn a_kdoc_link_targets_are_found_at_their_offsets() {
        // `[Report]`, `[label][Other.Name]`, `[a.b.Name]`; the code span,
        // the inline link `[x](url)` and `[a b]` name nothing.
        let comment = "/** Shows a [Report], [label][Other.Name], [a.b.Name] `[Code]` [x](url) [a b]. */";
        let targets = super::link_targets(comment);
        let names: Vec<&str> = targets.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["Report", "Other.Name", "a.b.Name"]);
        for (name, offset) in &targets {
            assert!(comment[*offset..].starts_with(name.as_str()));
        }
    }

    #[test]
    fn a_kdoc_link_in_a_fence_or_on_a_later_line_is_found_by_its_place() {
        let comment = "/**\n * ```\n * [Hidden]\n * ```\n *   [Shown]\n */";
        let targets = super::link_targets(comment);
        assert_eq!(targets.len(), 1);
        let (name, offset) = &targets[0];
        assert_eq!(name, "Shown");
        let start = Position { line: 10, column: 0 };
        let place = super::position_in(start, comment, *offset);
        assert_eq!(place, Position { line: 14, column: 6 });
    }

    #[test]
    fn a_param_must_name_an_identifier_to_be_listed() {
        // `@param <H>` of the stdlib writes a type parameter with its
        // brackets and no name: the Kotlin LSP lists none of it.
        assert!(!super::is_identifier("<H>"));
        assert!(!super::is_identifier(""));
        assert!(super::is_identifier("H"));
        assert!(super::is_identifier("`when`"));
        assert!(super::is_identifier("_value1"));
    }

    #[test]
    fn a_fenced_code_block_loses_its_common_indent() {
        // Spaces after the star: 1, 3, 5 -> 0, 2, 4.
        assert_eq!(
            kdoc_body(&["```", " one", "   three", "     five", "```"]),
            vec!["```", "one", "  three", "    five", "```"]
        );
        // 3, 5 -> 0, 2.
        assert_eq!(
            kdoc_body(&["```", "   three", "     five", "```"]),
            vec!["```", "three", "  five", "```"]
        );
        // 5, blank, 9 -> 4, blank, 8.
        assert_eq!(
            kdoc_body(&["```", "     five", "", "         nine", "```"]),
            vec!["```", "    five", "", "        nine", "```"]
        );
        // 7, 7 -> 4, 4.
        assert_eq!(
            kdoc_body(&["```", "       seven", "       seven", "```"]),
            vec!["```", "    seven", "    seven", "```"]
        );
        // 6, 5, 4 -> 6, 5, 4.
        assert_eq!(
            kdoc_body(&["```", "      six", "     five", "    four", "```"]),
            vec!["```", "      six", "     five", "    four", "```"]
        );
        // Tab, tab tab -> 4 spaces, 4 spaces and a tab.
        assert_eq!(
            kdoc_body(&["```", "\tone", "\t\ttwo", "```"]),
            vec!["```", "    one", "    \ttwo", "```"]
        );
        // A fence at 3 spaces in a list item, code at 3 and 5 -> 0 and 2.
        assert_eq!(
            kdoc_body(&["   ```kotlin", "   three", "     five", "   ```"]),
            vec!["```kotlin", "three", "  five", "```"]
        );
        // A tilde fence; a ``` line inside it is code.
        assert_eq!(
            kdoc_body(&["~~~", "   ```", "     five", "~~~"]),
            vec!["~~~", "```", "  five", "~~~"]
        );
        // A 4-backtick fence with a ``` line and a 5-backtick line inside.
        assert_eq!(
            kdoc_body(&["````", "   ```", "     five", "   `````", "````"]),
            vec!["````", "```", "  five", "`````", "````"]
        );
        // An unclosed fence: 3, 5 -> 0, 2.
        assert_eq!(
            kdoc_body(&["```", "   three", "     five"]),
            vec!["```", "three", "  five"]
        );
    }

    #[test]
    fn an_actual_in_a_jvm_file_goes_to_its_expect_in_an_intermediate_set() {
        let (_directory, snapshot) = snapshot_over(&[
            (
                "jvmMain/kotlinx/coroutines/Builders.kt",
                "package kotlinx.coroutines\n\npublic actual fun <T> runBlocking(context: CoroutineContext, block: suspend CoroutineScope.() -> T): T = TODO()\n",
            ),
            (
                "concurrentMain/kotlinx/coroutines/Builders.concurrent.kt",
                "package kotlinx.coroutines\n\npublic expect fun <T> runBlocking(context: CoroutineContext, block: suspend CoroutineScope.() -> T): T\n",
            ),
        ]);
        let found = actual(&snapshot, "jvmMain/kotlinx/coroutines/Builders.kt", "runBlocking", false);
        let (file, _, at) = expect_declaration(&snapshot, &found).expect("the expect");
        assert!(file.uri.as_str().ends_with("concurrentMain/kotlinx/coroutines/Builders.concurrent.kt"));
        assert_eq!(at, Position { line: 2, column: 22 });
    }

    #[test]
    fn an_actual_goes_to_the_expect_with_the_same_receiver() {
        let (_directory, snapshot) = snapshot_over(&[
            (
                "commonMain/kotlinx/coroutines/CoroutineContext.common.kt",
                "package kotlinx.coroutines\n\npublic expect fun CoroutineScope.newCoroutineContext(addedContext: CoroutineContext): CoroutineContext\npublic expect fun CoroutineContext.newCoroutineContext(addedContext: CoroutineContext): CoroutineContext\n",
            ),
            (
                "jvmMain/kotlinx/coroutines/CoroutineContext.kt",
                "package kotlinx.coroutines\n\npublic actual fun CoroutineContext.newCoroutineContext(addedContext: CoroutineContext): CoroutineContext = TODO()\n",
            ),
        ]);
        let found = actual(&snapshot, "jvmMain/kotlinx/coroutines/CoroutineContext.kt", "newCoroutineContext", true);
        let (file, _, at) = expect_declaration(&snapshot, &found).expect("the expect");
        assert!(file.uri.as_str().ends_with("commonMain/kotlinx/coroutines/CoroutineContext.common.kt"));
        assert_eq!(at, Position { line: 3, column: 35 });
    }

    #[test]
    fn an_actual_without_an_expect_has_no_expect_place() {
        let (_directory, snapshot) = snapshot_over(&[(
            "jvmMain/kotlinx/coroutines/Builders.kt",
            "package kotlinx.coroutines\n\npublic actual fun <T> runBlocking(context: CoroutineContext): T = TODO()\n",
        )]);
        let found = actual(&snapshot, "jvmMain/kotlinx/coroutines/Builders.kt", "runBlocking", false);
        assert!(expect_declaration(&snapshot, &found).is_none());
    }

    #[test]
    fn an_actual_without_defaults_shows_the_defaults_of_its_expect() {
        let (_directory, snapshot) = snapshot_over(&[
            (
                "commonMain/kotlinx/coroutines/Delay.common.kt",
                "package kotlinx.coroutines\n\npublic expect fun delay(millis: Long = 1L, tag: String): Unit\n",
            ),
            (
                "jvmMain/kotlinx/coroutines/Delay.kt",
                "package kotlinx.coroutines\n\npublic actual fun delay(millis: Long, tag: String): Unit = TODO()\n",
            ),
        ]);
        let found = actual(&snapshot, "jvmMain/kotlinx/coroutines/Delay.kt", "delay", false);
        let (header, _) = super::super::hover::hover_parts(&snapshot, &found).expect("the hover");
        assert!(header.contains("millis: Long = ..., tag: String)"), "{header}");
    }

    #[test]
    fn an_actual_takes_the_defaults_of_the_expect_overload_it_matches() {
        let (_directory, snapshot) = snapshot_over(&[
            (
                "commonMain/kotlinx/coroutines/Delay.common.kt",
                "package kotlinx.coroutines\n\npublic expect fun delay(millis: Long = 1L): Unit\npublic expect fun delay(tag: String): Unit\n",
            ),
            (
                "jvmMain/kotlinx/coroutines/Delay.kt",
                "package kotlinx.coroutines\n\npublic actual fun delay(tag: String): Unit = TODO()\n",
            ),
        ]);
        let found = actual(&snapshot, "jvmMain/kotlinx/coroutines/Delay.kt", "delay", false);
        let (header, _) = super::super::hover::hover_parts(&snapshot, &found).expect("the hover");
        assert!(header.contains("(tag: String)"), "{header}");
    }

    #[test]
    fn a_reference_link_with_a_spaced_label_shows_its_label_plain() {
        // `[label][target]` with a label of several words: the label is the
        // text shown, and a target that names nothing leaves it plain.
        let (_directory, snapshot) = snapshot_over(&[(
            "jvmMain/kotlinx/coroutines/Delay.kt",
            "package kotlinx.coroutines\n\npublic actual fun delay(millis: Long): Unit = TODO()\n",
        )]);
        let found = actual(&snapshot, "jvmMain/kotlinx/coroutines/Delay.kt", "delay", false);
        let declaration = super::super::hover::Declaration {
            node: found.node,
            line_shift: 0,
            parents: Vec::new(),
        };
        let resolver = super::Resolver {
            snapshot: &snapshot,
            found: &found,
            declaration: &declaration,
        };
        assert_eq!(
            resolver.line("Prints the [detailed description][Nowhere.missing] of this."),
            "Prints the detailed description of this."
        );
        assert_eq!(resolver.line("a [label][Nowhere] b"), "a label b");
        // A single bracket with a space names nothing: it stays as written.
        assert_eq!(resolver.line("a [two words] b"), "a [two words] b");
    }
}
