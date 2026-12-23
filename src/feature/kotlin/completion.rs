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
use super::aliases;
use crate::interop;
use crate::feature::semantic::{same_module, type_parameter_names};
use super::inference::{self, Written, kotlin_written, substitute};
use super::java_hover;
use super::java_method;
use super::nested_names;
use super::ranking::{self, Key};
pub(super) use super::ranking::match_tier;
use super::kdoc;
use crate::feature::features;
use crate::feature::completion::member_site;
use crate::feature::semantic::{
    Bindings, ExtensionCandidate, FileView, Found, Snapshot, Type, members_of,
};
use crate::language::Language;
use crate::parser::{Position, Syn};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Method,
    Function,
    Property,
    /// A `val` or `var` of the primary constructor.
    Variable,
    /// A `const val`.
    Constant,
    Operator,
    /// A class, interface or object nested in a Kotlin type.
    Struct,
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

struct Entry {
    key: Key,
    item: Item,
    /// The names what is typed is matched against: the label, and for a
    /// property made of a Java getter also the getter's own name
    /// (`getAbs` finds `absolutePath`).
    matched: Vec<String>,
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
    let mut receiver = crate::feature::features(file.language).receiver_type(&site.receiver);
    let probe_file = world.file(&file.uri)?;
    let mut family: Vec<Found<'_>> = world.family_at(&receiver, probe_file, at);
    // A Java collection Kotlin maps (`java.util.Iterator<String>`) is the
    // Kotlin type of it for a Kotlin value: `MutableIterator<String>`.
    if let Some(head) = family.first()
        && head.file.language == Language::Java
        && let package = crate::feature::semantic::package_of(world, head.file).unwrap_or_default()
        && let Some(kotlin) = interop::kotlin_type_of_java_class(&package, &head.name.text)
    {
        let mapped = Type {
            name: kotlin.to_owned(),
            qualifier: Some("kotlin.collections".to_owned()),
            ..receiver.clone()
        };
        let mapped_family = world.family_at(&mapped, probe_file, at);
        if !mapped_family.is_empty() {
            receiver = mapped;
            family = mapped_family;
        }
    }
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
    let operators = operators_of(&family, &mut sources);
    let mut entries: Vec<Entry> = Vec::new();
    let mut member_names: Vec<(String, usize)> = Vec::new();
    // Java members that take a functional interface: an extension of the
    // same name that takes a Kotlin function stays listed beside them.
    let mut sam_names: Vec<(String, usize)> = Vec::new();
    for (class_index, class) in family.iter().enumerate() {
        if class.file.language == Language::Java {
            let mut listed = JavaMembers {
                entries: &mut entries,
                member_names: &mut member_names,
                sam_names: &mut sam_names,
            };
            java_class_members(world, probe_file, class, class_index, bound_group, &site.prefix, &mut listed);
            continue;
        }
        for (member, name) in members_of(class.node) {
            let property = match member.kind.as_str() {
                "method_declaration" => false,
                // A `val` of the primary constructor is a property too.
                "field_declaration" | "formal_parameter" => true,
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
            let written = inference::written(&class.bindings);
            let Some(mut item) = render(world, &found, &declaration, &written, false) else {
                continue;
            };
            if property {
                if member.kind == "formal_parameter" {
                    item.kind = Some(Kind::Variable);
                }
                push(&mut entries, 0, class_index * 2, &site.prefix, item, (0, 0), 0);
                continue;
            }
            let arity = parameter_count(&declaration);
            if class_index > 0 && member_names.contains(&(item.label.clone(), arity)) {
                continue;
            }
            member_names.push((item.label.clone(), arity));
            // An override of an operator is one, written so or not
            // (`override fun iterator()` of `Collection`).
            if item.kind == Some(Kind::Method)
                && operators.contains(&(item.label.clone(), arity))
                && modifiers_with(declaration.node, &[], class.file.library)
                    .words
                    .iter()
                    .any(|word| word == "override")
            {
                item.kind = Some(Kind::Operator);
            }
            let group = if class.name.text == "Any" || !class.file.library {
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
                    class_index * 2,
                    &site.prefix,
                    bracketed,
                    &declaration,
                );
            }
            // A member whose last parameter is a function is listed as the
            // `{ … }` call too, before the one with parentheses.
            if let Some(variant) =
                lambda_variant(world, class.file, &declaration, &item, &written, &[], "")
            {
                let length = (parameter_count(&declaration), item.detail.len());
                push(&mut entries, group, class_index * 2, &site.prefix, variant, length, 0);
            }
            push_function(
                &mut entries,
                group,
                class_index * 2,
                &site.prefix,
                item,
                &declaration,
            );
        }
    }
    // What the Java classes the Kotlin collections stand for add, after
    // the Kotlin members and before those of `Any`.
    let any_index = family
        .iter()
        .position(|class| class.name.text == "Any")
        .unwrap_or(family.len());
    for item in mapped_java_members(world, probe_file, &family, &mut member_names, &mut sam_names, &site.prefix) {
        push(&mut entries, bound_group, (any_index * 2).saturating_sub(1), &site.prefix, item, (0, 0), 1);
    }
    // An array's `clone()`, which the sources do not write.
    if let Some(head) = family.first()
        && head.name.text.ends_with("Array")
    {
        // Read through an `out` projection, the element is the type
        // captured for it.
        let projected = receiver
            .arguments
            .first()
            .map(kotlin_written)
            .filter(|element| element.starts_with("out ") && receiver.arguments.len() == 1);
        let written = projected.map_or_else(
            || receiver.written(),
            |element| format!("{}<Captured({element})>", receiver.name),
        );
        let item = Item {
            label: "clone".to_owned(),
            detail: "()".to_owned(),
            description: written,
            kind: None,
            declaration: None,
            documented: false,
        };
        push(&mut entries, 1, family.len() * 2, &site.prefix, item, (0, 0), 0);
    }
    let scope_parameters = type_parameters_at(probe_file, at);
    let unbounded = unbounded_type_parameters(probe_file, at);
    let candidates = world.extension_candidates(&receiver, probe_file, at);
    // The place of a type parameter or `Any` receiver in a candidate's rank.
    let family_size = world.family_at(&receiver, probe_file, at).len().max(1);
    let wanted = site.expected.as_ref().map(kotlin_written);
    // Inside a lambda the type of the enclosing declaration is not what
    // the value is wanted as.
    let in_lambda = crate::feature::semantic::path_to(&probe_file.tree, at)
        .iter()
        .any(|node| matches!(node.kind.as_str(), "lambda_literal" | "lambda_expression"));
    for candidate in candidates {
        let ExtensionCandidate {
            found,
            rank,
            property,
            unimported,
        } = candidate;
        let Some(snippet) = sources.snippet(found.file, found.node) else {
            continue;
        };
        let Some(declaration) = snippet.declaration(found.name.start) else {
            continue;
        };
        let library = found.file.library;
        let words = modifiers_with(declaration.node, &[], library).words;
        let outside = found.file.uri != probe_file.uri;
        if (words.iter().any(|word| word == "private") && (library || outside))
            || (words.iter().any(|word| word == "internal")
                && (library || !same_module(&probe_file.uri, &found.file.uri)))
        {
            continue;
        }
        // `@DeprecatedSinceKotlin(hiddenSince = ..)` and `DeprecationLevel.HIDDEN`
        // sit either above the declaration (as sibling expressions) or in its
        // own modifiers; both hide it from completion.
        let hidden = |annotation: &Syn| {
            annotation.text.contains("HIDDEN") || annotation.text.contains("hiddenSince")
        };
        if declaration.leading_annotations().iter().any(|annotation| hidden(annotation))
            || declaration.node.first("modifiers").is_some_and(|modifiers| {
                modifiers
                    .children
                    .iter()
                    .any(|modifier| modifier.kind == "annotation" && hidden(modifier))
            })
        {
            continue;
        }
        if !receiver_bound_holds(&declaration, &family)
            || !argument_bounds_hold(world, probe_file, at, &declaration, &found.bindings, &unbounded)
        {
            continue;
        }
        let mut written = inference::call_site(&declaration, &found.bindings, &family);
        if let Some(receiver) = receiver_text(&declaration) {
            inference::definitely_non_null(&mut written, &inference::bounds(&declaration), &receiver, &scope_parameters);
        }
        let Some(mut item) = render(world, &found, &declaration, &written, true) else {
            continue;
        };
        let unfixed = inference::unfixed(&declaration, &written);
        item.detail = inference::unfixed_results(&item.detail, &unfixed);
        let nullable = receiver_text(&declaration).is_some_and(|text| text.ends_with('?'));
        let distance = rank;
        // Only the value's own class is ranked by how its receiver fits:
        // `filterIsInstance` of a `List` stays among the `filter*` names.
        let looseness = receiver_text(&declaration)
            .filter(|_| distance == 0)
            .map_or(0, |written| ranking::looseness(&written, &receiver));
        let rank = ranking::receiver_rank(rank, family_size) * 2 + usize::from(nullable);
        // The place's type ranks the extensions of a class. `Unit` wants
        // nothing, and an extension of any value (`let`) is not weighed.
        let fit = match wanted.as_deref().filter(|wanted| !in_lambda && *wanted != "Unit" && rank < 4) {
            Some(wanted) => ranking::fit(world, probe_file, at, &declaration, &found.bindings, &item.description, wanted),
            None => 0,
        };
        let package = crate::feature::semantic::package_of(world, found.file).unwrap_or_default();
        let receiver = receiver_text(&declaration).unwrap_or_default();
        let suffix = format!(" for {receiver} in {package}");
        item.detail.push_str(&suffix);
        if property {
            let first = entries.len();
            push(&mut entries, 0, rank * 2 + 1, &site.prefix, item, (0, 0), 0);
            for entry in &mut entries[first..] {
                entry.key.unimported = unimported;
            }
            continue;
        }
        // A member of the same name and arity hides the extension.
        let count = parameter_count(&declaration);
        let key = (item.label.clone(), count);
        if member_names.contains(&key) && !sam_names.contains(&key) {
            continue;
        }
        let variant = lambda_variant(world, found.file, &declaration, &item, &written, &unfixed, suffix.as_str());
        let length = (count, item.detail.len());
        let first = entries.len();
        if let Some(variant) = variant {
            push(&mut entries, 2, rank, &site.prefix, variant, length, 0);
        }
        push(&mut entries, 2, rank, &site.prefix, item, length, 1);
        for entry in &mut entries[first..] {
            entry.key.fit = fit;
            entry.key.looseness = looseness;
            entry.key.distance = distance;
            entry.key.unimported = unimported;
        }
        if is_deprecated(&declaration) {
            for entry in &mut entries[first..] {
                entry.key.deprecated = true;
            }
        }
    }
    if let Some(wanted) = &wanted {
        for entry in &mut entries {
            // A Java method of the wanted platform type (`LocalDate!`) is
            // wanted too, and comes before one of the plain type.
            let java = entry.item.kind.is_none() && entry.item.detail.starts_with('(');
            entry.key.exact_java = java && entry.item.description == *wanted;
            entry.key.unwanted = entry.key.group == 1
                && aliases::without_expansion(&entry.item.description) != *wanted
                && !(java && entry.item.description.strip_suffix('!') == Some(wanted.as_str()));
            // The rank of a member of group 1 is how its name matches.
            entry.key.unwanted_operator = entry.key.unwanted
                && entry.key.rank == 2
                && entry.item.kind == Some(Kind::Operator);
        }
    }
    // Where the place wants no type, an operator of the receiver's own class
    // matched inside its name is listed before the members of `Any` matched
    // from their start (`iterator()` before `toString()` for `t`).
    for entry in &mut entries {
        if wanted.is_none()
            && entry.key.group == 1
            && entry.key.rank == 2
            && entry.item.kind == Some(Kind::Operator)
            && entry.key.tier < any_index as u8 * 2
        {
            entry.key.rank = 0;
        }
    }
    entries.retain(|entry| {
        entry
            .matched
            .iter()
            .any(|name| match_tier(name, &site.prefix).is_some())
    });
    for entry in &mut entries {
        entry.key.weigh_name(&site.prefix);
    }
    entries.sort_by(|left, right| left.key.cmp(&right.key));
    let mut seen: Vec<(String, String, String)> = Vec::new();
    let mut items: Vec<Item> = Vec::new();
    for entry in entries {
        let signature = (
            entry.item.label.clone(),
            entry.item.detail.clone(),
            entry.item.description.clone(),
        );
        // An extension on a nearer receiver hides one of the same name and
        // parameters on a farther one (`Collection<T>.toMutableList()`
        // hides `Iterable<T>.toMutableList()`); the nearer is listed first.
        if let Some((parameters, _)) = entry.item.detail.split_once(" for ") {
            let hidden = items.iter().any(|known| {
                known.label == entry.item.label
                    && known
                        .detail
                        .split_once(" for ")
                        .is_some_and(|(known_parameters, receiver)| {
                            known_parameters == parameters
                                && Some(receiver) != entry.item.detail.split_once(" for ").map(|(_, r)| r)
                        })
            });
            if hidden {
                continue;
            }
        }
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

/// The members of the Java classes the Kotlin collections of `family`
/// stand for ([`interop::mapped_java_collection`]) that Kotlin shows and
/// `family` does not declare, as the Kotlin LSP lists them: no kind,
/// Kotlin's platform types with the receiver's type arguments written in,
/// and no `!` after a generic type. Each is added to `member_names`.
fn mapped_java_members(
    world: &Snapshot,
    from: &FileView,
    family: &[Found<'_>],
    member_names: &mut Vec<(String, usize)>,
    sam_names: &mut Vec<(String, usize)>,
    prefix: &str,
) -> Vec<Item> {
    let mut items = Vec::new();
    for class in family {
        let package = crate::feature::semantic::package_of(world, class.file).unwrap_or_default();
        let Some((java, mutable)) = interop::mapped_java_collection(&package, &class.name.text)
        else {
            continue;
        };
        let Some(java_class) = world.type_named(java, from) else {
            continue;
        };
        let kotlin_parameters = type_parameter_names(class.node);
        let standing: Written = type_parameter_names(java_class.node)
            .into_iter()
            .zip(&kotlin_parameters)
            .filter_map(|(java_parameter, kotlin_parameter)| {
                let bound = class.bindings.get(kotlin_parameter)?;
                Some((java_parameter, kotlin_written(bound)))
            })
            .collect();
        for (member, _) in members_of(java_class.node) {
            if member.kind != "method_declaration" {
                continue;
            }
            let Some((name, detail, description, words)) =
                java_hover::kotlin_view(member, false)
            else {
                continue;
            };
            if words.iter().any(|word| word == "static" || word == "private")
                || !interop::shows_mapped_java_member(java, &name.text, mutable)
            {
                continue;
            }
            let arity = java_arity(member);
            let key = (name.text.clone(), arity);
            if member_names.contains(&key) {
                continue;
            }
            member_names.push(key.clone());
            let item = Item {
                label: name.text.clone(),
                detail: annotated_detail(world, &java_class, member, &name.text, prefix, &detail, &standing),
                description: substitute(&description, &standing).replace(">!", ">"),
                kind: None,
                declaration: Some((java_class.file.uri.clone(), name.start)),
                documented: false,
            };
            if let Some(variant) = sam_variant(world, from, &item, arity) {
                sam_names.push(key);
                items.push(variant);
            }
            items.push(item);
        }
    }
    items
}

/// How many parameters a Java method declares.
fn java_arity(method: &Syn) -> usize {
    method.child("parameters").map_or(0, |parameters| {
        parameters
            .children
            .iter()
            .filter(|parameter| {
                matches!(parameter.kind.as_str(), "formal_parameter" | "spread_parameter")
            })
            .count()
    })
}

/// Where [`java_class_members`] lists what it finds.
struct JavaMembers<'l> {
    entries: &'l mut Vec<Entry>,
    /// The name and arity of the members listed so far.
    member_names: &'l mut Vec<(String, usize)>,
    /// Those of them that take a functional interface.
    sam_names: &'l mut Vec<(String, usize)>,
}

/// The members of a Java class of the receiver's family as the Kotlin LSP
/// lists them: its public instance methods as they are written in Kotlin's
/// platform types with the receiver's type arguments in, and each getter
/// (`getName()`, `isEmpty()` returning `boolean`) as the property it reads
/// as (`name (from getName())`) in place of the method, in the order the
/// class writes them. A member a class nearer the receiver has by the same
/// name and parameter count is hidden by it, and what `Any` declares is
/// left to `Any`.
fn java_class_members(
    world: &Snapshot,
    from: &FileView,
    class: &Found<'_>,
    class_index: usize,
    group: u8,
    prefix: &str,
    listed: &mut JavaMembers<'_>,
) {
    let package = crate::feature::semantic::package_of(world, class.file).unwrap_or_default();
    // Of a class Kotlin has a type of its own for (`CharSequence`), whose
    // source is not read, only the JDK members Kotlin lists.
    let mapped = interop::is_mapped_java_class(&package, &class.name.text);
    let written = inference::written(&class.bindings);
    let in_interface = class.node.kind == "interface_declaration";
    let same_package = world.package(class.file) == world.package(from);
    let hiding = listed.member_names.len();
    // A class file has no parameter names (`p0`), and what it declares of
    // `equals` is listed, not what `Any` declares.
    let class_file = java_hover::is_jar_source(class.file);
    let shown = |words: &[String]| {
        let has = |word: &str| words.iter().any(|written| written == word);
        let public = has("public") || in_interface;
        !(has("static") || has("private") || has("protected") || !public && !same_package)
    };
    let paired = paired_setters(class, class_file, &written, &shown);
    for (order, (member, named)) in members_of(class.node).into_iter().enumerate() {
        // A public field is a property of its name and type (`x: Int`).
        if member.kind == "field_declaration" {
            let Some(description) = java_hover::kotlin_fields(member).and_then(|fields| {
                fields
                    .into_iter()
                    .find(|(field, _)| field.start == named.start)
                    .map(|(_, description)| description)
            }) else {
                continue;
            };
            let Some(tier) = match_tier(&named.text, prefix) else {
                continue;
            };
            if !shown(&java_hover::modifiers_of(member)) {
                continue;
            }
            let description = platform_or_known(
                substitute(&description, &written).replace(">!", ">"),
                class.file.library,
            );
            listed.entries.push(Entry {
                key: Key {
                    group: 0,
                    rank: class_index * 2,
                    tier,
                    order,
                    label: named.text.clone(),
                    ..Key::default()
                },
                item: Item {
                    label: named.text.clone(),
                    detail: String::new(),
                    description,
                    kind: None,
                    declaration: Some((class.file.uri.clone(), named.start)),
                    documented: false,
                },
                matched: vec![named.text.clone()],
            });
            continue;
        }
        if member.kind != "method_declaration" {
            continue;
        }
        let Some((name, detail, description, words)) =
            java_hover::kotlin_view(
                member,
                // The JDK's abstract interface methods read from its class
                // files have no parameter names; its default methods keep
                // them.
                class_file || (in_interface && member.child("body").is_none()),
            )
        else {
            continue;
        };
        if !shown(&words) {
            continue;
        }
        let arity = java_arity(member);
        // `Any` lists what it declares of these once.
        let any_member = matches!((name.text.as_str(), arity), ("toString" | "hashCode", 0))
            || (name.text == "equals" && arity == 1 && !class_file);
        if any_member
            || mapped && !interop::lists_mapped_java_member(&package, &class.name.text, &name.text)
        {
            continue;
        }
        if listed.member_names[..hiding].contains(&(name.text.clone(), arity)) {
            continue;
        }
        listed.member_names.push((name.text.clone(), arity));
        // A setter is part of the property of its getter, not listed alone.
        if arity == 1 && paired.contains(&name.text) {
            continue;
        }
        let raw = substitute(&description, &written);
        let substituted = raw.replace(">!", ">");
        let description = platform_or_known(substituted.clone(), class.file.library);
        let property = (arity == 0)
            .then(|| interop::synthetic_property(&name.text, description == "Boolean"))
            .flatten();
        if let Some(property) = property {
            let matched = vec![property.clone(), name.text.clone()];
            // `size (from getSize()/setSize())` where a setter pairs with it.
            let mut detail = format!(" (from {}()", name.text);
            if let Some(setter) = interop::setter_of_getter(&name.text)
                .filter(|setter| paired.contains(setter))
            {
                detail.push_str(&format!("/{setter}()"));
            }
            detail.push(')');
            if !matched.iter().any(|name| match_tier(name, prefix).is_some()) {
                continue;
            }
            let tier = matched
                .iter()
                .filter_map(|name| match_tier(name, prefix))
                .min()
                .unwrap_or(0);
            listed.entries.push(Entry {
                key: Key {
                    group: 0,
                    rank: class_index * 2,
                    tier,
                    order,
                    label: property.clone(),
                    ..Key::default()
                },
                item: Item {
                    label: property,
                    detail,
                    description,
                    kind: None,
                    declaration: None,
                    documented: false,
                },
                matched,
            });
            continue;
        }
        // A JDK method the external annotations do not list keeps its `!`.
        let description = if class.file.library && !class_file && match_tier(&name.text, prefix).is_some() {
            java_method::jdk_return_type(world, class, member, &raw)
        } else {
            description
        };
        let detail = annotated_detail(world, class, member, &name.text, prefix, &detail, &written);
        let item = Item {
            label: name.text.clone(),
            detail,
            description,
            kind: None,
            declaration: Some((class.file.uri.clone(), name.start)),
            documented: false,
        };
        let width = item.detail.len();
        // A method whose one parameter is a Java functional interface is
        // listed as the `{ … }` call too, before the one with parentheses.
        if let Some(variant) = sam_variant(world, from, &item, arity) {
            listed.sam_names.push((name.text.clone(), arity));
            push(listed.entries, group, class_index * 2, prefix, variant, (arity, width), 0);
        }
        push(listed.entries, group, class_index * 2, prefix, item, (arity, width), 1);
    }
}

/// A Java type as the Kotlin LSP writes it in a completion item. A type
/// declared in the project's own Java source has no nullability the Kotlin
/// LSP can read, so it stays a platform type (`String!`). A library class
/// carries external annotations that decide it, so its `!` is dropped here
/// and [`java_hover::jdk_return_type`] puts it back where the annotations
/// leave it open.
fn platform_or_known(written: String, library: bool) -> String {
    if library {
        written.trim_end_matches('!').to_owned()
    } else {
        written
    }
}

/// The setters of a Java class that Kotlin pairs with one of its getters
/// into one property: the setter of the getter's name
/// ([`interop::setter_of_getter`]) that takes one value of the type the
/// getter returns and returns nothing. Only the members `shown` keeps (by
/// their modifiers) count.
fn paired_setters(
    class: &Found<'_>,
    class_file: bool,
    written: &Written,
    shown: &dyn Fn(&[String]) -> bool,
) -> Vec<String> {
    let kotlin = |text: &str| {
        substitute(text, written)
            .replace(">!", ">")
            .trim_end_matches('!')
            .to_owned()
    };
    // Each getter's setter name with the type it returns, and each
    // one-value setter's name with the type it takes.
    let mut getters: Vec<(String, String)> = Vec::new();
    let mut setters: Vec<(String, String)> = Vec::new();
    for (member, named) in members_of(class.node) {
        if member.kind != "method_declaration" {
            continue;
        }
        let text = named.text.as_str();
        let arity = if text.starts_with("set") {
            1
        } else if text.starts_with("get") || text.starts_with("is") {
            0
        } else {
            continue;
        };
        if java_arity(member) != arity {
            continue;
        }
        let Some((name, detail, description, words)) = java_hover::kotlin_view(member, class_file)
        else {
            continue;
        };
        if !shown(&words) {
            continue;
        }
        let description = kotlin(&description);
        if arity == 1 {
            let taken = detail
                .strip_prefix('(')
                .and_then(|detail| detail.strip_suffix(')'))
                .and_then(|parameter| parameter.split_once(": "))
                .map(|(_, taken)| kotlin(taken));
            if let Some(taken) = taken.filter(|_| description == "Unit") {
                setters.push((name.text.clone(), taken));
            }
        } else if interop::synthetic_property(&name.text, description == "Boolean").is_some()
            && let Some(setter) = interop::setter_of_getter(&name.text)
        {
            getters.push((setter, description));
        }
    }
    setters
        .into_iter()
        .filter(|setter| getters.contains(setter))
        .map(|(name, _)| name)
        .collect()
}

/// The parameters of a Java method as Kotlin lists them in a completion: the
/// receiver's type arguments written in and `!` on a platform type, but not
/// on a parameter the JDK's external annotations mark `@NotNull` or
/// `@Nullable` (`Predicate<in Layer>`, `p0: Path`). Only a method `prefix` matches is
/// looked up in the annotations.
fn annotated_detail(
    world: &Snapshot,
    class: &Found<'_>,
    member: &Syn,
    name: &str,
    prefix: &str,
    detail: &str,
    standing: &Written,
) -> String {
    let show = |text: &str| substitute(&platform_variances(text, standing), standing);
    if match_tier(name, prefix).is_some() {
        java_method::jdk_parameters(world, class, member, detail, &show)
    } else {
        show(detail)
    }
}

/// `Consumer<in T>` of a Java method as `Consumer<in T!>`, where `T` is a
/// type parameter `standing` gives a type: the type that stands for it is a
/// platform type, as `Iterator<T!>` has it. A bound written as a class stays
/// as it is.
fn platform_variances(detail: &str, standing: &Written) -> String {
    let mut text = detail.to_owned();
    for parameter in standing.keys() {
        for variance in ["in", "out"] {
            for end in ['>', ','] {
                text = text.replace(
                    &format!("{variance} {parameter}{end}"),
                    &format!("{variance} {parameter}!{end}"),
                );
            }
        }
    }
    text
}

/// `{ action: (JsonNode) -> Unit }` for `forEach(action: Consumer<in JsonNode>)`.
fn sam_variant(world: &Snapshot, from: &FileView, item: &Item, arity: usize) -> Option<Item> {
    if arity != 1 || item.detail.starts_with("(vararg ") {
        return None;
    }
    let parameter = item.detail.strip_prefix('(')?.strip_suffix(')')?;
    let (name, written) = parameter.split_once(": ")?;
    let function = aliases::function_type_of(world, from, written.trim_end_matches('!'))?;
    // A parameter written without a platform `!` (`@NotNull`) has none in
    // the function type either.
    let function = if written.contains('!') {
        function.replace("!!", "!")
    } else {
        function.replace('!', "")
    };
    Some(Item {
        detail: format!(" {{ {name}: {function} }}"),
        ..item.clone()
    })
}

/// The name and arity of every function a class of `family` declares
/// `operator`.
fn operators_of<'a>(family: &[Found<'a>], sources: &mut Sources<'a>) -> Vec<(String, usize)> {
    let mut operators = Vec::new();
    for class in family {
        for (member, name) in members_of(class.node) {
            if member.kind != "method_declaration" {
                continue;
            }
            let Some(snippet) = sources.snippet(class.file, member) else {
                continue;
            };
            let Some(declaration) = snippet.declaration(name.start) else {
                continue;
            };
            let words = modifiers_with(declaration.node, &[], class.file.library).words;
            if words.iter().any(|word| word == "operator") {
                operators.push((name.text.clone(), parameter_count(&declaration)));
            }
        }
    }
    operators
}

/// How many value parameters a function declares.
fn parameter_count(declaration: &Declaration<'_>) -> usize {
    declaration
        .node
        .first("function_value_parameters")
        .map_or(0, |parameters| parameters.all("parameter").count())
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
            arity: length.0,
            lambda,
            width: length.1,
            ..Key::default()
        },
        matched: vec![item.label.clone()],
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
    let parameters = parameter_count(declaration);
    let length = (parameters, item.detail.len());
    push(entries, group, rank, prefix, item, length, 1);
}

/// Whether the declaration is marked `@Deprecated` (or
/// `@DeprecatedSinceKotlin`), above it or among its modifiers.
fn is_deprecated(declaration: &Declaration<'_>) -> bool {
    let marked = |annotation: &Syn| annotation.text.trim_start().starts_with("@Deprecated");
    declaration.leading_annotations().iter().any(|annotation| marked(annotation))
        || declaration.node.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .children
                .iter()
                .any(|modifier| modifier.kind == "annotation" && marked(modifier))
        })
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

/// The names of the type parameters the code at `at` sees.
fn type_parameters_at(file: &FileView, at: Position) -> Vec<String> {
    crate::feature::semantic::path_to(&file.tree, at)
        .into_iter()
        .flat_map(type_parameter_names)
        .collect()
}

/// The type parameters in scope at `at` with no bound, inline or in a
/// `where` clause.
fn unbounded_type_parameters(file: &FileView, at: Position) -> Vec<String> {
    let mut unbounded = Vec::new();
    for node in crate::feature::semantic::path_to(&file.tree, at) {
        let Some(parameters) = node.first("type_parameters") else {
            continue;
        };
        let constraints: Vec<&str> = node
            .first("type_constraints")
            .into_iter()
            .flat_map(|constraints| constraints.all("type_constraint"))
            .filter_map(|constraint| constraint.children.first())
            .map(|name| name.text.as_str())
            .collect();
        unbounded.extend(
            parameters
                .all("type_parameter")
                .filter(|parameter| parameter.first("type_bound").is_none())
                .filter_map(|parameter| parameter.first("type_identifier"))
                .filter(|name| !constraints.contains(&name.text.as_str()))
                .map(|name| name.text.clone()),
        );
    }
    unbounded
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

/// Whether the types the receiver's arguments fix for the extension's own
/// type parameters meet the bounds written for them (`T : Comparable<T>` of
/// `Iterable<T>.max()` is not met by a `List<Node>`). A type whose supertypes
/// are not known (an unresolved name) meets every bound; a type parameter of
/// the code calling, written without a bound, meets `Any` only. The parameter
/// that is the receiver itself is checked by [`receiver_bound_holds`].
fn argument_bounds_hold(
    world: &Snapshot,
    probe_file: &FileView,
    at: Position,
    declaration: &Declaration<'_>,
    bindings: &crate::feature::semantic::Bindings,
    unbounded: &[String],
) -> bool {
    let receiver = receiver_text(declaration).unwrap_or_default();
    let receiver = receiver.trim_end_matches('?');
    let declared = inference::bounds(declaration);
    declared.iter().all(|(name, bounds)| {
        if name == receiver {
            return true;
        }
        let Some(actual) = bindings.get(name) else {
            return true;
        };
        let family = world.family_at(actual, probe_file, at);
        if family.is_empty() && !unbounded.contains(&actual.name) {
            return true;
        }
        bounds.iter().all(|bound| {
            let bound = bound.trim_end_matches('?');
            let bound = bound.split('<').next().unwrap_or(bound);
            bound == "Any"
                || declared.iter().any(|(other, _)| other == bound)
                || family.iter().any(|class| class.name.text == bound)
        })
    })
}

/// `{ block: (T) -> Unit }` of a function whose last parameter is a
/// function and the others have defaults.
fn lambda_variant(
    snapshot: &Snapshot,
    from: &FileView,
    declaration: &Declaration<'_>,
    item: &Item,
    written: &Written,
    unfixed: &[String],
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
    let parameter_type = last.children.iter().find(|child| is_type_node(child))?;
    let is_function = parameter_type.kind == "function_type"
        || parameter_type
            .walk()
            .into_iter()
            .next()
            .is_some_and(|first| first.kind == "function_type")
        || (parameter_type.kind == "nullable_type"
            && parameter_type
                .walk()
                .into_iter()
                .any(|inner| inner.kind == "function_type"))
        || parameter_type.kind == "parenthesized_type";
    let name = last.first("identifier")?.text.clone();
    if !is_function {
        // A Java functional interface, by the alias it is written as.
        let written_type = substitute(&type_text(parameter_type), written);
        let function = aliases::sam_function_type(snapshot, from, &written_type)?;
        let detail = format!(" {{ {name}: {function} }}{suffix}");
        return Some(Item {
            detail,
            ..item.clone()
        });
    }
    let listed = anonymous_function_types(&format!("{name}: {}", type_text(parameter_type)));
    let listed = inference::unfixed_results(&substitute(&listed, written), unfixed);
    let detail = format!(" {{ {listed} }}{suffix}");
    Some(Item {
        detail,
        ..item.clone()
    })
}

/// The item of a function or property declaration, `None` where it is
/// neither.
pub(super) fn render(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    written: &Written,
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
                .map(|parameters| {
                    let listed = parameter_list_with(parameters, true);
                    aliases::with_expansions(snapshot, found.file, parameters, listed)
                })
                .unwrap_or_default();
            let returns = node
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
                detail: substitute(&format!("({parameters})"), written),
                description: aliases::with_expansion(snapshot, found.file, &substitute(&returns, written)),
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
            let returns = declared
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
                description: aliases::with_expansion(snapshot, found.file, &substitute(&returns, written)),
                kind: Some(if words.iter().any(|word| word == "const") {
                    Kind::Constant
                } else {
                    Kind::Property
                }),
                declaration: origin.clone(),
                documented,
            })
        }
        "class_parameter" => {
            let label = node.first("identifier")?.text.clone();
            let returns = node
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
                description: aliases::with_expansion(snapshot, found.file, &substitute(&returns, written)),
                kind: Some(Kind::Variable),
                declaration: origin.clone(),
                documented,
            })
        }
        _ => None,
    }
}

/// The static methods, fields and nested types of a Java class named
/// before the `.` (`Checks.i`), as the Kotlin LSP lists them: each whose
/// name matches what is typed, the best matches first (by name among those that start with what is typed) and otherwise as the class declares them, with
/// Kotlin's platform types and no kind. `None` where the type is not one
/// of the other language's.
fn static_items(
    site: &crate::feature::completion::MemberSite,
    file: &FileView,
) -> Option<Vec<Item>> {
    let world = &site.world;
    let probe_file = world.file(&file.uri)?;
    let owner = world.type_named(&site.receiver.name, probe_file)?;
    // Kotlin names a nested type through its outer type (`Member.Staff`);
    // the rest of a Kotlin type is not listed after its name here.
    let kotlin_owner = owner.file.language == probe_file.language;
    let same_package = world.package(owner.file) == world.package(probe_file);
    let body = owner.node.child("body")?;
    // Members of an interface are public and static without saying so.
    let in_interface = owner.node.kind == "interface_declaration";
    let owner_name = owner.name.text.clone();
    let mut listed: Vec<(u8, Item)> = Vec::new();
    for member in &body.children {
        if kotlin_owner && !java_hover::is_type_declaration(member.kind.as_str()) {
            continue;
        }
        let entries: Vec<(&Syn, String, String, Vec<String>)> = match member.kind.as_str() {
            "method_declaration" => {
                let Some((name, detail, description, words)) =
                    java_hover::kotlin_view(member, java_hover::is_jar_source(owner.file))
                else {
                    continue;
                };
                vec![(name, detail, description, words)]
            }
            // An enum constant is a public static field of the enum.
            "enum_constant" => {
                let Some(name) = member.child("name") else {
                    continue;
                };
                let words = vec!["public".to_owned(), "static".to_owned()];
                vec![(name, String::new(), owner_name.clone(), words)]
            }
            "field_declaration" => {
                let Some(names) = java_hover::kotlin_fields(member) else {
                    continue;
                };
                let words = java_hover::modifiers_of(member);
                names
                    .into_iter()
                    .map(|(name, type_)| (name, String::new(), type_, words.clone()))
                    .collect()
            }
            kind if java_hover::is_type_declaration(kind) => {
                let Some(name) = member.child("name") else {
                    continue;
                };
                // `Options (com.demo.Checks)`: where the type is nested.
                let detail = format!(
                    " ({})",
                    java_hover::qualified_name(world, &owner).unwrap_or_default()
                );
                let mut words = java_hover::modifiers_of(member);
                // An enum, interface, record or annotation is static by
                // what it is.
                if kind != "class_declaration" {
                    words.push("static".to_owned());
                }
                vec![(name, detail, String::new(), words)]
            }
            _ => continue,
        };
        let is_method = member.kind == "method_declaration";
        for (name, detail, description, words) in entries {
            let has = |word: &str| words.iter().any(|written| written == word);
            let declaration = Found {
                file: owner.file,
                node: member,
                name,
                bindings: Default::default(),
            };
            let description = nested_names::with_outer_types(world, &declaration, &description);
            let is_static = kotlin_owner || has("static") || in_interface && !is_method;
            let public = has("public") || in_interface;
            if !is_static || has("private") || has("protected") || !public && !same_package {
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
                    kind: kotlin_owner.then_some(Kind::Struct),
                    declaration: Some((owner.file.uri.clone(), name.start)),
                    documented: false,
                },
            ));
        }
    }
    // Stable: the class's own order within a tier.
    // The Kotlin LSP lists nested Kotlin types by name within a tier.
    if kotlin_owner {
        listed.sort_by(|(left_tier, left), (right_tier, right)| {
            (left_tier, &left.label).cmp(&(right_tier, &right.label))
        });
    } else if site.prefix.is_empty() {
        listed.sort_by_key(|(tier, _)| *tier);
    } else {
        // Of what is typed, the names that start with it come by name
        // (`MAX_DEPTH` before `MAX_SIZE`, the Kotlin LSP answers); the other
        // matches stay as the class declares them.
        listed.sort_by(|(left_tier, left), (right_tier, right)| {
            let by_name = |tier: &u8, item: &Item| (*tier, (*tier == 0).then(|| item.label.clone()));
            by_name(left_tier, left).cmp(&by_name(right_tier, right))
        });
    }
    Some(listed.into_iter().map(|(_, item)| item).collect())
}

/// What choosing an item writes at the cursor: the name of a property, a
/// call of a function (its lambda between braces where the item is the
/// brace variant). An item with no kind and a parameter list is a Java
/// method, called as any function is.
pub fn insert_text(item: &Item) -> String {
    match item.kind {
        None if item.detail.starts_with('(') => format!("{}()", item.label),
        Some(Kind::Property | Kind::Variable | Kind::Constant | Kind::Operator | Kind::Struct) | None => item.label.clone(),
        Some(Kind::Method | Kind::Function) if item.detail.starts_with(" {") => {
            format!("{} {{  }}", item.label)
        }
        Some(Kind::Method | Kind::Function) => format!("{}()", item.label),
    }
}

/// The KDoc of the declaration whose name is at `at` of the file at `uri`,
/// as Markdown.
pub fn documentation(snapshot: &Snapshot, uri: &Url, at: Position) -> Option<String> {
    let file = snapshot
        .file(uri)
        .or_else(|| snapshot.read_library_at(uri))?;
    let found = declaration_named_at(snapshot, file, at)?;
    // A Java method listed for a Kotlin file: where it is from, its header.
    if !features(file.language).has_top_level_functions() {
        return java_hover::completion_markup(snapshot, &found);
    }
    let found = super::twin::documented(snapshot, &found).unwrap_or(found);
    let lines: Vec<&str> = found.file.text.lines().collect();
    let snippet = Snippet::of(&lines, found.node)?;
    let declaration = snippet.declaration(found.name.start)?;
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
                "enum_constant" => child.child("name"),
                kind if java_hover::is_type_declaration(kind) => child.child("name"),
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

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use super::unbounded_type_parameters;
    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    #[test]
    fn a_bound_in_a_where_clause_is_a_bound() {
        let source = "fun <A, B : Any, C> f(a: A) where C : Comparable<C> {\n    a\n}\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let at = Position { line: 1, column: 4 };
        assert_eq!(unbounded_type_parameters(file, at), ["A"]);
    }
}
