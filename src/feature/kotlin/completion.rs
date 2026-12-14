//! What the Kotlin LSP offers after the `.` of a value: its members, then
//! the extensions it has, each as the Kotlin LSP words and orders it.
//!
//! The declarations are read from the file as the grammar parses it (see
//! [`super::hover`]), the types they mention with what the receiver's type
//! arguments stand for written in.

use std::collections::HashMap;

use tower_lsp::lsp_types::Url;

use super::hover::{
    Declaration, Snippet, anonymous_function_types, is_type_node, modifiers_with,
    parameter_list_with, type_text,
};
use super::java_hover;
use super::kdoc;
use crate::feature::features;
use crate::feature::completion::member_site;
use crate::feature::semantic::Type;
use crate::feature::semantic::{
    Bindings, ExtensionCandidate, FileView, Found, Snapshot, members_of,
};
use crate::parser::{Position, Syn};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Method,
    Function,
    Property,
    Operator,
}

/// One item of the list, in the order it is listed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    /// What follows the label: `(index: Int)`, ` for T in kotlin`.
    pub detail: String,
    /// The type of a property, what a function returns.
    pub description: String,
    pub kind: Option<Kind>,
    /// Where it is declared, to document it once it is asked for.
    pub declaration: Option<(Url, Position)>,
    /// Whether a comment is written above it.
    pub documented: bool,
}

/// How well what is typed matches a name: its start, the humps of its camel
/// case, or its letters spread over it.
fn match_tier(label: &str, prefix: &str) -> Option<u8> {
    if prefix.is_empty() {
        return Some(0);
    }
    let lowered = label.to_lowercase();
    let wanted = prefix.to_lowercase();
    if lowered.starts_with(&wanted) {
        return Some(0);
    }
    let letters: Vec<char> = label.chars().collect();
    let pattern: Vec<char> = wanted.chars().collect();
    if humps_match(&letters, 0, &pattern) {
        return Some(1);
    }
    lowered.contains(&wanted).then_some(2)
}

/// Whether `pattern` is the start of a hump of `label` (a capital) followed
/// by letters that go on in it or begin a later hump.
fn humps_match(label: &[char], from: usize, pattern: &[char]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return true;
    };
    (from..label.len()).any(|at| {
        let begins_hump = at == 0 || label[at].is_uppercase();
        if !begins_hump || label[at].to_lowercase().next() != Some(*first) {
            return false;
        }
        // How many of the letters that follow go on in this hump.
        let run = rest
            .iter()
            .enumerate()
            .take_while(|(offset, letter)| {
                label.get(at + 1 + offset).is_some_and(|next| {
                    !next.is_uppercase() && next.to_lowercase().next() == Some(**letter)
                })
            })
            .count();
        (0..=run)
            .rev()
            .any(|taken| humps_match(label, at + 1 + taken, &rest[taken..]))
    })
}

/// The ordering key of an item: what the Kotlin LSP files it under.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    group: u8,
    rank: usize,
    tier: u8,
    label: String,
    /// Of overloads of one name: fewer parameters first, then the shorter.
    length: (usize, usize),
    lambda: u8,
}

struct Entry {
    key: Key,
    item: Item,
}

/// The lines of the files the declarations are read from.
#[derive(Default)]
struct Sources<'a> {
    lines: HashMap<String, Vec<&'a str>>,
}

impl<'a> Sources<'a> {
    /// The declaration `node` of `file`, parsed on its own.
    fn snippet(&mut self, file: &'a FileView, node: &Syn) -> Option<Snippet> {
        let lines = self
            .lines
            .entry(file.uri.to_string())
            .or_insert_with(|| file.text.lines().collect());
        Snippet::of(lines, node)
    }
}

/// The items after the `.` at `at` of a value, in the order to list them;
/// none when the cursor is not after one.
pub fn member_items(snapshot: &Snapshot, file: &FileView, at: Position) -> Option<Vec<Item>> {
    let site = member_site(snapshot, file, at);
    let site = site?;
    if site.names_type {
        return static_items(&site, file);
    }
    let world = &site.world;
    let receiver = crate::feature::features(file.language).receiver_type(&site.receiver);
    let probe_file = world.file(&file.uri)?;
    let mut family: Vec<Found<'_>> = world.family_at(&receiver, probe_file, at);
    // A value of a type parameter lists what its bound declares after its
    // extensions; what `Any` declares stays with the members.
    let bound_group = if world.builtin_family(&receiver, probe_file).is_empty() {
        3
    } else {
        1
    };
    if !family.iter().any(|class| class.name.text == "Any")
        && let Some(any) = world.type_named("Any", probe_file)
    {
        family.push(any);
    }
    let mut sources = Sources::default();
    let mut entries: Vec<Entry> = Vec::new();
    let mut member_names: Vec<(String, usize)> = Vec::new();
    for (class_index, class) in family.iter().enumerate() {
        for (member, name) in members_of(class.node) {
            let property = match member.kind.as_str() {
                "method_declaration" => false,
                "field_declaration" => true,
                _ => continue,
            };
            let Some(snippet) = sources.snippet(class.file, member) else {
                continue;
            };
            let Some(declaration) = snippet.declaration(name.start) else {
                continue;
            };
            if !visible(&declaration, class, probe_file, at) {
                continue;
            }
            let found = Found {
                file: class.file,
                node: member,
                name,
                bindings: class.bindings.clone(),
            };
            let Some(item) = render(world, &found, &declaration, &class.bindings, false) else {
                continue;
            };
            if property {
                push(&mut entries, 0, class_index * 2, &site.prefix, item, (0, 0), 0);
                continue;
            }
            let parameter_count = declaration
                .node
                .first("function_value_parameters")
                .map_or(0, |parameters| parameters.all("parameter").count());
            if member_names.contains(&(item.label.clone(), parameter_count))
                && class_index > 0
                && member_names
                    .iter()
                    .any(|(known, count)| *known == item.label && *count == parameter_count)
            {
                continue;
            }
            member_names.push((item.label.clone(), parameter_count));
            let group = if class.name.text == "Any" {
                1
            } else {
                bound_group
            };
            let operator = item.kind == Some(Kind::Operator);
            let label = item.label.clone();
            let indexed = operator && matches!(label.as_str(), "get" | "set");
            if indexed {
                let mut bracketed = item.clone();
                bracketed.label = "[]".to_owned();
                push_function(
                    &mut entries,
                    group,
                    class_index,
                    &site.prefix,
                    bracketed,
                    &declaration,
                );
            }
            push_function(
                &mut entries,
                group,
                class_index,
                &site.prefix,
                item,
                &declaration,
            );
        }
    }
    // An array's `clone()`, which the sources do not write.
    if let Some(head) = family.first()
        && head.name.text.ends_with("Array")
    {
        let written = receiver.written();
        let item = Item {
            label: "clone".to_owned(),
            detail: "()".to_owned(),
            description: written,
            kind: None,
            declaration: None,
            documented: false,
        };
        push(&mut entries, 1, family.len(), &site.prefix, item, (0, 0), 0);
    }
    let candidates = world.extension_candidates(&receiver, probe_file, at);
    for candidate in candidates {
        let ExtensionCandidate {
            found,
            rank,
            property,
        } = candidate;
        let Some(snippet) = sources.snippet(found.file, found.node) else {
            continue;
        };
        let Some(declaration) = snippet.declaration(found.name.start) else {
            continue;
        };
        let library = found.file.library;
        let words = modifiers_with(declaration.node, &[], library).words;
        if words
            .iter()
            .any(|word| word == "private" || word == "internal")
            && (library || found.file.uri != probe_file.uri)
        {
            continue;
        }
        if declaration.leading_annotations().iter().any(|annotation| {
            annotation.text.contains("HIDDEN") || annotation.text.contains("hiddenSince")
        }) {
            continue;
        }
        if !receiver_bound_holds(&declaration, &family) {
            continue;
        }
        let bindings = found.bindings.clone();
        let Some(mut item) = render(world, &found, &declaration, &bindings, true) else {
            continue;
        };
        let nullable = receiver_text(&declaration).is_some_and(|text| text.ends_with('?'));
        let rank = rank * 2 + usize::from(nullable);
        let package = crate::feature::semantic::package_of(world, found.file).unwrap_or_default();
        let receiver = receiver_text(&declaration).unwrap_or_default();
        let suffix = format!(" for {receiver} in {package}");
        item.detail.push_str(&suffix);
        if property {
            push(&mut entries, 0, rank * 2 + 1, &site.prefix, item, (0, 0), 0);
            continue;
        }
        // A member of the same name and arity hides the extension.
        let count = declaration
            .node
            .first("function_value_parameters")
            .map_or(0, |parameters| parameters.all("parameter").count());
        if member_names.contains(&(item.label.clone(), count)) {
            continue;
        }
        let variant = lambda_variant(&declaration, &item, &bindings, suffix.as_str());
        let length = (count, item.detail.len());
        if let Some(variant) = variant {
            push(&mut entries, 2, rank, &site.prefix, variant, length, 0);
        }
        push(&mut entries, 2, rank, &site.prefix, item, length, 1);
    }
    entries.retain(|entry| match_tier(&entry.item.label, &site.prefix).is_some());
    entries.sort_by(|left, right| left.key.cmp(&right.key));
    let mut seen: Vec<(String, String, String)> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    for entry in entries {
        let signature = (
            entry.item.label.clone(),
            entry.item.detail.clone(),
            entry.item.description.clone(),
        );
        if let Some(at) = seen.iter().position(|known| *known == signature) {
            // The same declaration written for another platform: the one
            // that documents it wins.
            if !items[at].documented && entry.item.documented {
                items[at] = entry.item;
            }
            continue;
        }
        seen.push(signature);
        items.push(entry.item);
    }
    Some(items)
}

fn push(
    entries: &mut Vec<Entry>,
    group: u8,
    rank: usize,
    prefix: &str,
    item: Item,
    length: (usize, usize),
    lambda: u8,
) {
    let Some(tier) = match_tier(&item.label, prefix) else {
        return;
    };
    // A member is ranked by how well it matches before the class it comes
    // from; an extension by how near its receiver is before that.
    let (rank, tier) = if group == 1 {
        (usize::from(tier), rank as u8)
    } else {
        (rank, tier)
    };
    entries.push(Entry {
        key: Key {
            group,
            rank,
            tier,
            label: item.label.clone(),
            length,
            lambda,
        },
        item,
    });
}

fn push_function(
    entries: &mut Vec<Entry>,
    group: u8,
    rank: usize,
    prefix: &str,
    item: Item,
    declaration: &Declaration<'_>,
) {
    let parameters = declaration
        .node
        .first("function_value_parameters")
        .map_or(0, |parameters| parameters.all("parameter").count());
    let length = (parameters, item.detail.len());
    push(entries, group, rank, prefix, item, length, 1);
}

/// Whether a member is one the cursor may use: not a private one of another
/// class.
fn visible(
    declaration: &Declaration<'_>,
    class: &Found<'_>,
    at_file: &FileView,
    at: Position,
) -> bool {
    let words = modifiers_with(declaration.node, &[], class.file.library).words;
    let private = words.iter().any(|word| word == "private");
    let protected = words.iter().any(|word| word == "protected");
    let internal = words.iter().any(|word| word == "internal");
    if private {
        return class.file.uri == at_file.uri && class.node.start <= at && at <= class.node.end;
    }
    if protected {
        return false;
    }
    !(internal && class.file.library)
}

/// The type an extension is declared on, as written.
fn receiver_text(declaration: &Declaration<'_>) -> Option<String> {
    let node = declaration.node;
    let end = match node.kind.as_str() {
        "function_declaration" => node.child("name")?.start,
        _ => node.first("variable_declaration")?.start,
    };
    node.children
        .iter()
        .take_while(|child| child.start < end)
        .find(|child| is_type_node(child))
        .map(type_text)
}

/// Whether the bound of an extension's own type parameter, where the
/// receiver is that parameter, holds for the value's type
/// (`T : Annotation` of `annotationClass`).
fn receiver_bound_holds(declaration: &Declaration<'_>, family: &[Found<'_>]) -> bool {
    let Some(receiver) = receiver_text(declaration) else {
        return true;
    };
    let receiver = receiver.trim_end_matches('?');
    let Some(parameters) = declaration.node.first("type_parameters") else {
        return true;
    };
    let declared: Vec<&str> = parameters
        .all("type_parameter")
        .filter_map(|parameter| parameter.first("identifier").map(|name| name.text.as_str()))
        .collect();
    if !declared.contains(&receiver) {
        return true;
    }
    // The inline bound (`<T : A>`) and every `where T : B` clause must hold.
    let mut bounds: Vec<String> = Vec::new();
    for parameter in parameters.all("type_parameter") {
        let named = parameter
            .first("identifier")
            .is_some_and(|name| name.text == receiver);
        if named && let Some(bound) = parameter.children.iter().find(|child| is_type_node(child)) {
            bounds.push(type_text(bound));
        }
    }
    if let Some(constraints) = declaration.node.first("type_constraints") {
        for constraint in constraints.all("type_constraint") {
            let named = constraint
                .first("identifier")
                .is_some_and(|name| name.text == receiver);
            if named && let Some(bound) = constraint.children.iter().find(|child| is_type_node(child)) {
                bounds.push(type_text(bound));
            }
        }
    }
    bounds.iter().all(|bound| {
        let bound = bound.trim_end_matches('?');
        let bound = bound.split('<').next().unwrap_or(bound);
        // A bound on another type parameter (`C : R`) is inferred.
        bound == "Any"
            || declared.contains(&bound)
            || family.iter().any(|class| class.name.text == bound)
    })
}

/// `{ block: (T) -> Unit }` of a function whose last parameter is a
/// function and the others have defaults.
fn lambda_variant(
    declaration: &Declaration<'_>,
    item: &Item,
    bindings: &Bindings,
    suffix: &str,
) -> Option<Item> {
    let parameters = declaration.node.first("function_value_parameters")?;
    let mut listed: Vec<(&Syn, bool)> = Vec::new();
    for (index, child) in parameters.children.iter().enumerate() {
        if child.kind == "parameter" {
            let defaulted = parameters
                .children
                .get(index + 1)
                .is_some_and(|next| next.kind == "=");
            listed.push((child, defaulted));
        }
    }
    let (last, _) = *listed.last()?;
    if listed[..listed.len() - 1]
        .iter()
        .any(|(_, defaulted)| !defaulted)
    {
        return None;
    }
    let written = last.children.iter().find(|child| is_type_node(child))?;
    let is_function = written.kind == "function_type"
        || written
            .walk()
            .into_iter()
            .next()
            .is_some_and(|first| first.kind == "function_type")
        || (written.kind == "nullable_type"
            && written
                .walk()
                .into_iter()
                .any(|inner| inner.kind == "function_type"))
        || written.kind == "parenthesized_type";
    if !is_function {
        return None;
    }
    let name = last.first("identifier")?.text.clone();
    let listed = anonymous_function_types(&format!("{name}: {}", type_text(written)));
    let detail = format!(" {{ {} }}{}", substitute(&listed, bindings), suffix);
    Some(Item {
        detail,
        ..item.clone()
    })
}

/// The item of a function or property declaration, `None` where it is
/// neither.
fn render(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    bindings: &Bindings,
    extension: bool,
) -> Option<Item> {
    let node = declaration.node;
    let library = found.file.library;
    let words = modifiers_with(node, &[], library).words;
    let origin = Some((found.file.uri.clone(), found.name.start));
    let documented = declaration.comment().is_some();
    match node.kind.as_str() {
        "function_declaration" => {
            let label = node.child("name")?.text.clone();
            let parameters = node
                .first("function_value_parameters")
                .map(|parameters| parameter_list_with(parameters, true))
                .unwrap_or_default();
            let written = node
                .children
                .iter()
                .skip_while(|child| child.kind != "function_value_parameters")
                .skip(1)
                .find(|child| is_type_node(child))
                .map(type_text)
                .or_else(|| {
                    let expression = node
                        .first("function_body")
                        .is_some_and(|body| body.first("=").is_some());
                    if expression {
                        snapshot
                            .type_of_declaration(found)
                            .map(|inferred| kotlin_written(&inferred))
                    } else {
                        None
                    }
                })
                .unwrap_or_else(|| "Unit".to_owned());
            let operator = words.iter().any(|word| word == "operator");
            Some(Item {
                label,
                detail: substitute(&format!("({parameters})"), bindings),
                description: substitute(&written, bindings),
                kind: Some(if operator {
                    Kind::Operator
                } else if extension {
                    Kind::Function
                } else {
                    Kind::Method
                }),
                declaration: origin.clone(),
                documented,
            })
        }
        "property_declaration" => {
            let declared = node.first("variable_declaration")?;
            let label = declared.first("identifier")?.text.clone();
            let written = declared
                .children
                .iter()
                .find(|child| is_type_node(child))
                .map(type_text)
                .or_else(|| {
                    snapshot
                        .type_of_declaration(found)
                        .map(|inferred| kotlin_written(&inferred))
                })
                .unwrap_or_default();
            Some(Item {
                label,
                detail: String::new(),
                description: substitute(&written, bindings),
                kind: Some(Kind::Property),
                declaration: origin.clone(),
                documented,
            })
        }
        "class_parameter" => {
            let label = node.first("identifier")?.text.clone();
            let written = node
                .children
                .iter()
                .find(|child| is_type_node(child))
                .map(type_text)
                .unwrap_or_default();
            // Only a parameter that is a property is a member.
            if node.first("val").is_none() && node.first("var").is_none() {
                return None;
            }
            Some(Item {
                label,
                detail: String::new(),
                description: substitute(&written, bindings),
                kind: Some(Kind::Property),
                declaration: origin.clone(),
                documented,
            })
        }
        _ => None,
    }
}

/// A type as Kotlin writes it: a star projection is `*`, not Java's `?`.
fn kotlin_written(written: &Type) -> String {
    let mut starred = written.clone();
    star_projections(&mut starred);
    starred.written()
}

fn star_projections(written: &mut Type) {
    if written.name == "?" && written.wildcard.is_none() {
        "*".clone_into(&mut written.name);
    }
    for argument in &mut written.arguments {
        star_projections(argument);
    }
}

/// `text` with each type parameter bound in `bindings` written as what it
/// stands for.
fn substitute(text: &str, bindings: &Bindings) -> String {
    // A projection of the stdlib's own variance annotations is not shown.
    let text = text.replace("@UnsafeVariance ", "");
    let text = text.as_str();
    if bindings.is_empty() {
        return text.to_owned();
    }
    let mut result = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, result: &mut String| {
        if let Some(bound) = bindings.get(word.as_str()) {
            result.push_str(&kotlin_written(bound));
        } else {
            result.push_str(word);
        }
        word.clear();
    };
    for character in text.chars() {
        if character.is_alphanumeric() || character == '_' {
            word.push(character);
        } else {
            flush(&mut word, &mut result);
            result.push(character);
        }
    }
    flush(&mut word, &mut result);
    result
}

/// The KDoc of the declaration whose name is at `at` of the file at `uri`,
/// as Markdown.
/// The static methods of a Java class named before the `.` (`Checks.i`),
/// as the Kotlin LSP lists them: each whose name matches what is typed,
/// the best matches first and otherwise as the class declares them, with
/// Kotlin's platform types and no kind. `None` where the type is not one
/// of the other language's.
fn static_items(
    site: &crate::feature::completion::MemberSite,
    file: &FileView,
) -> Option<Vec<Item>> {
    let world = &site.world;
    let probe_file = world.file(&file.uri)?;
    let owner = world.type_named(&site.receiver.name, probe_file)?;
    if owner.file.language == probe_file.language {
        return None;
    }
    let same_package = world.package(owner.file) == world.package(probe_file);
    let body = owner.node.child("body")?;
    let mut listed: Vec<(u8, Item)> = Vec::new();
    for member in &body.children {
        if member.kind != "method_declaration" {
            continue;
        }
        let Some((name, detail, description, words)) = java_hover::kotlin_view(member) else {
            continue;
        };
        let has = |word: &str| words.iter().any(|written| written == word);
        if !has("static") || has("private") || has("protected") || !has("public") && !same_package {
            continue;
        }
        let Some(tier) = match_tier(&name.text, &site.prefix) else {
            continue;
        };
        listed.push((
            tier,
            Item {
                label: name.text.clone(),
                detail,
                description,
                kind: None,
                declaration: Some((owner.file.uri.clone(), name.start)),
                documented: false,
            },
        ));
    }
    // Stable: the class's own order within a tier.
    listed.sort_by_key(|(tier, _)| *tier);
    Some(listed.into_iter().map(|(_, item)| item).collect())
}

/// What choosing an item writes at the cursor: the name of a property, a
/// call of a function (its lambda between braces where the item is the
/// brace variant). An item with no kind and a parameter list is a Java
/// method, called as any function is.
pub fn insert_text(item: &Item) -> String {
    match item.kind {
        None if item.detail.starts_with('(') => format!("{}()", item.label),
        Some(Kind::Property | Kind::Operator) | None => item.label.clone(),
        Some(Kind::Method | Kind::Function) if item.detail.starts_with(" {") => {
            format!("{} {{  }}", item.label)
        }
        Some(Kind::Method | Kind::Function) => format!("{}()", item.label),
    }
}

pub fn documentation(snapshot: &Snapshot, uri: &Url, at: Position) -> Option<String> {
    let file = snapshot
        .file(uri)
        .or_else(|| snapshot.read_library_at(uri))?;
    let found = declaration_named_at(snapshot, file, at)?;
    // A Java method listed for a Kotlin file: where it is from, its header.
    if !features(file.language).has_top_level_functions() {
        return java_hover::completion_markup(snapshot, &found);
    }
    let lines: Vec<&str> = file.text.lines().collect();
    let snippet = Snippet::of(&lines, found.node)?;
    let declaration = snippet.declaration(at)?;
    let comment = declaration.comment()?;
    Some(kdoc::markdown(
        snapshot,
        &found,
        &declaration,
        &comment.text,
    ))
    .filter(|text| !text.is_empty())
}

/// The declaration of the lowered tree whose name starts at `at`.
fn declaration_named_at<'a>(
    snapshot: &Snapshot,
    file: &'a FileView,
    at: Position,
) -> Option<Found<'a>> {
    let _ = snapshot;
    fn descend<'a>(file: &'a FileView, node: &'a Syn, at: Position) -> Option<Found<'a>> {
        for child in &node.children {
            if child.start > at || child.end < at {
                continue;
            }
            let name = match child.kind.as_str() {
                "method_declaration" => child.child("name"),
                "field_declaration" => child
                    .all("variable_declarator")
                    .find_map(|declarator| declarator.child("name")),
                _ => None,
            };
            if let Some(name) = name.filter(|name| name.start == at) {
                return Some(Found {
                    file,
                    node: child,
                    name,
                    bindings: Bindings::new(),
                });
            }
            if let Some(found) = descend(file, child, at) {
                return Some(found);
            }
        }
        None
    }
    descend(file, &file.tree, at)
}
