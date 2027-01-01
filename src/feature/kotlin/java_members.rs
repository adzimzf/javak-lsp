//! The members of the Java classes a Kotlin completion lists: the Java
//! class itself and the Java classes Kotlin collections stand for.

use std::cmp::Reverse;

use super::completion::{Item, Entry, annotated_detail, sam_variant, paired_setters, push, match_tier};
use super::inference::{Written, kotlin_written, substitute};
use super::{inference, java_hover, java_method};
use super::ranking::Key;
use crate::feature::semantic::{FileView, Found, Snapshot, Type, members_of, type_parameter_names};
use crate::interop;
use crate::parser::Syn;

/// The members of the Java classes the Kotlin collections of `family`
/// stand for ([`interop::mapped_java_collection`]) that Kotlin shows and
/// `family` does not declare, as the Kotlin LSP lists them: no kind,
/// Kotlin's platform types with the receiver's type arguments written in,
/// and no `!` after a generic type. Each is added to `member_names`.
pub(super) fn mapped_java_members(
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
        let member_text = inference::member_written(class, &class.bindings);
        let standing: Written = type_parameter_names(java_class.node)
            .into_iter()
            .zip(&kotlin_parameters)
            .filter_map(|(java_parameter, kotlin_parameter)| {
                let bound = member_text.get(kotlin_parameter)?;
                Some((java_parameter, bound.clone()))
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
                description: {
                    // The external annotations of the JDK class decide the `!`.
                    let written = java_method::jdk_return_type(
                        world,
                        &java_class,
                        member,
                        &substitute(&description, &standing),
                    )
                    .replace(">!", ">");
                    // Kotlin adds `stream()` and `parallelStream()` to its
                    // collections itself: no platform type in them.
                    if interop::is_kotlin_stream_member(&name.text) {
                        written.replace('!', "")
                    } else {
                        written
                    }
                },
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

/// The types a Java method takes, without type arguments; `None` for a
/// type variable of the method or its class.
fn parameter_types(method: &Syn, class: &Syn) -> Vec<Option<String>> {
    let mut variables = type_parameter_names(class);
    variables.extend(type_parameter_names(method));
    method
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|parameter| matches!(parameter.kind.as_str(), "formal_parameter" | "spread_parameter"))
                .map(|parameter| {
                    let written = parameter.child("type")?.text.replace("...", "[]");
                    let bare = written.split('<').next().unwrap_or(&written).trim().to_owned();
                    let element = bare.trim_end_matches("[]");
                    (!variables.iter().any(|variable| variable == element)).then_some(bare)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// How many parameters a Java method declares.
pub(super) fn java_arity(method: &Syn) -> usize {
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
pub(super) struct JavaMembers<'l> {
    pub(super) entries: &'l mut Vec<Entry>,
    /// The name and arity of the members listed so far.
    pub(super) member_names: &'l mut Vec<(String, usize)>,
    /// Those of them that take a functional interface.
    pub(super) sam_names: &'l mut Vec<(String, usize)>,
    /// The name and parameter types of the Java methods listed so far
    /// (`None` for a type that is a type variable).
    pub(super) java_parameters: &'l mut Vec<(String, Vec<Option<String>>)>,
    /// The receiver is a type parameter: the Kotlin LSP lists the members
    /// of its bound by name, whichever class of the bound declares them and
    /// wherever the class writes them.
    pub(super) by_name: bool,
}

/// The members of a Java class of the receiver's family as the Kotlin LSP
/// lists them: its public instance methods as they are written in Kotlin's
/// platform types with the receiver's type arguments in, and each getter
/// (`getName()`, `isEmpty()` returning `boolean`) as the property it reads
/// as (`name (from getName())`) in place of the method, in the order the
/// class writes them. A member a class nearer the receiver has by the same
/// name and parameter count is hidden by it, and what `Any` declares is
/// left to `Any`.
pub(super) fn java_class_members(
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
    // What Kotlin shows of such a class is its own type, with no `!`.
    let kotlin_typed = interop::adds_after_extensions(&package, &class.name.text);
    let mut written = inference::member_written(class, &class.bindings);
    // A type nested in the class is written with the class's name
    // (`JsonNode.OverwriteMode!`).
    if let Some(body) = class.node.child("body") {
        for nested in &body.children {
            if matches!(
                nested.kind.as_str(),
                "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration"
            ) && let Some(name) = nested.child("name")
            {
                written
                    .entry(name.text.clone())
                    .or_insert_with(|| format!("{}.{}", class.name.text, name.text));
            }
        }
    }
    let in_interface = class.node.kind == "interface_declaration";
    let same_package = world.package(class.file) == world.package(from);
    let hiding = listed.member_names.len();
    let hiding_overloads = listed.java_parameters.len();
    // A class file has no parameter names (`p0`), and what it declares of
    // `equals` is listed, not what `Any` declares.
    let class_file = java_hover::is_jar_source(class.file);
    let shown = |words: &[String]| {
        let has = |word: &str| words.iter().any(|written| written == word);
        let public = has("public") || in_interface;
        !(has("static") || has("private") || has("protected") || !public && !same_package)
    };
    let paired = paired_setters(class, class_file, &written, &shown);
    let class_rank = if listed.by_name { 0 } else { member_rank(world, class, class_index) };
    // Only the receiver's own class introduces methods.
    let inherited = (class_index == 0 && !listed.by_name).then(|| inherited_methods(world, class));
    // The Kotlin LSP sorts the Java members of every class of the family
    // together (`write(char[])` of `Writer` among those of `StringWriter`).
    let tier_rank = 0;
    for (member, named) in members_of(class.node) {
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
                    rank: class_rank,
                    tier,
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
        // `Any` lists what it declares of these once: `Object` and a class
        // that does not override them add nothing. A class that does is
        // listed as the Java class's (`File.hashCode()`).
        // Of a class file read for a type parameter's bound, the Kotlin LSP
        // lists the `toString()` the class declares; `hashCode()` and what
        // the class does not declare are `Any`'s.
        let declared_any_member = name.text == "toString" && arity == 0 && (listed.by_name || !class_file);
        // Likewise the `equals` a class declares, for the bound of a type
        // parameter: it keeps the parameter name its class gives it.
        let declared_equals = name.text == "equals" && arity == 1 && listed.by_name;
        let any_member = !declared_any_member
            && !declared_equals
            && (matches!((name.text.as_str(), arity), ("toString" | "hashCode", 0))
                || (name.text == "equals" && arity == 1 && !class_file))
            && !overrides_any_member(&package, &class.name.text, &name.text, class_file);
        if any_member
            || mapped && !interop::lists_mapped_java_member(&package, &class.name.text, &name.text)
        {
            continue;
        }
        // A nearer method of the same name and parameter types overrides
        // it; one that takes other types is an overload the Kotlin LSP
        // lists too (`Writer.write(char[])` beside `StringWriter.write(int)`).
        let types = parameter_types(member, class.node);
        if listed.member_names[..hiding].contains(&(name.text.clone(), arity))
            && (arity == 0
                || listed.java_parameters[..hiding_overloads].iter().any(|(nearer, known)| {
                    *nearer == name.text
                        && known.len() == types.len()
                        && known.iter().zip(&types).all(|(a, b)| a.is_none() || b.is_none() || a == b)
                }))
        {
            continue;
        }
        listed.java_parameters.push((name.text.clone(), types));
        listed.member_names.push((name.text.clone(), arity));
        // A setter is part of the property of its getter, not listed alone.
        if arity == 1 && paired.contains(&name.text) {
            continue;
        }
        // Of a class file, the Kotlin LSP writes a Java collection it maps
        // as either of its two Kotlin types, `!` and all.
        let mixed = (class_file && !(name.text == "iterator" && arity == 0))
            .then(|| mixed_mutability_signature(member))
            .flatten();
        let detail = match &mixed {
            Some((parameters, _)) => parameters.iter().fold(detail, |detail, (from, to)| detail.replacen(from, to, 1)),
            None => detail,
        };
        let mixed_return = mixed.and_then(|(_, returned)| returned);
        let raw = substitute(&description, &written);
        // An array keeps its own `!` (`Array<Folder!>!`).
        let substituted = if raw.starts_with("Array<") { raw.clone() } else { raw.replace(">!", ">") };
        let description = match &mixed_return {
            Some(returned) => substitute(returned, &written),
            None => platform_or_known(substituted.clone(), class.file.library && !class_file),
        };
        // What overrides `Any` is written as `Any` writes it.
        let detail = if name.text == "equals" && arity == 1 {
            detail.replacen(": Any!", ": Any?", 1)
        } else {
            detail
        };
        let description = if name.text == "toString" && arity == 0 {
            "String".to_owned()
        } else if class_file {
            java_method::source_return_type(member, &description)
        } else {
            description
        };
        let property = (arity == 0)
            .then(|| interop::synthetic_property(&name.text, description == "Boolean"))
            .flatten();
        if let Some(property) = property {
            // The JDK getter a property is made of keeps its `!` where the
            // external annotations do not say more (`localizedMessage`).
            let description = if class.file.library && !class_file && !kotlin_typed && raw.ends_with('!') {
                java_method::jdk_return_type(world, class, member, &raw)
            } else {
                description
            };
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
            // A JDK getter the external annotations do not list keeps its `!`.
            let description = if class.file.library && !class_file && !mapped {
                java_method::jdk_return_type(world, class, member, &raw)
            } else {
                description
            };
            listed.entries.push(Entry {
                key: Key {
                    group: 0,
                    rank: class_rank,
                    from_getter: true,
                    split: (match_tier(&property, prefix).is_none(), false),
                    tier,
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
        // Of a class Kotlin maps (`spliterator()` of `Iterable`), the Kotlin
        // compiler lists the member from its own type, with no `!`.
        let description = if class.file.library && !class_file && !kotlin_typed && !(name.text == "toString" && arity == 0) && match_tier(&name.text, prefix).is_some() {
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
        let first = listed.entries.len();
        // A parameter of a platform type (`PrintStream!`) is no type an
        // extension writes (`PrintStream`), so the extension is no copy of
        // the member and stays listed beside it.
        if item.detail.contains('!') {
            listed.sam_names.push((name.text.clone(), arity));
        }
        // A method whose one parameter is a Java functional interface is
        // listed as the `{ … }` call too, before the one with parentheses.
        // A Java `get` is an operator in Kotlin: it is listed as `[]` too.
        if name.text == "get" && arity >= 1 {
            let mut bracketed = item.clone();
            bracketed.label = "[]".to_owned();
            push(listed.entries, group, tier_rank, prefix, bracketed, (arity, width), 1);
        }
        if let Some(variant) = sam_variant(world, from, &item, arity) {
            listed.sam_names.push((name.text.clone(), arity));
            push(listed.entries, group, tier_rank, prefix, variant, (arity, width), 0);
        }
        push(listed.entries, group, tier_rank, prefix, item, (arity, width), 1);
        let overrides = |methods: &Vec<(String, usize)>| methods.iter().any(|(known, count)| *known == name.text && *count == arity);
        if inherited.as_ref().is_some_and(|methods| !overrides(methods)) {
            for entry in &mut listed.entries[first..] {
                entry.key.introduced = Reverse(true);
            }
        }
        // A `@Deprecated` method comes after the others of its class, as an
        // extension does.
        if is_deprecated_method(member) {
            for entry in &mut listed.entries[first..] {
                entry.key.deprecated = true;
            }
        }
    }
}

/// The name and arity of the methods a class can override: `Object`'s, and
/// those its supertypes declare.
fn inherited_methods(world: &Snapshot, class: &Found<'_>) -> Vec<(String, usize)> {
    let mut methods = vec![("equals".to_owned(), 1), ("hashCode".to_owned(), 0), ("toString".to_owned(), 0)];
    for supertype in world.with_supertypes(class).iter().skip(1) {
        for (member, named) in members_of(supertype.node) {
            if member.kind == "method_declaration" {
                methods.push((named.text.clone(), java_arity(member)));
            }
        }
    }
    methods
}

/// Whether `hashCode()` or `equals(Object)` that class `class` declares is
/// an override the Kotlin LSP lists as the class's own. Of `Object`, and of
/// a class file, it lists `Any`'s.
fn overrides_any_member(package: &str, class: &str, name: &str, class_file: bool) -> bool {
    !class_file && matches!(name, "hashCode" | "equals") && !(package == "java.lang" && class == "Object")
}

/// Whether a Java method is marked `@Deprecated` among its modifiers.
fn is_deprecated_method(member: &Syn) -> bool {
    member.first("modifiers").is_some_and(|modifiers| {
        modifiers.children.iter().any(|modifier| {
            matches!(modifier.kind.as_str(), "marker_annotation" | "annotation")
                && modifier.text.trim_start().starts_with("@Deprecated")
        })
    })
}

/// A Java type as the Kotlin LSP writes it in a completion item. A type
/// declared in the project's own Java source has no nullability the Kotlin
/// LSP can read, so it stays a platform type (`String!`). A library class
/// carries external annotations that decide it, so its `!` is dropped here
/// and [`java_hover::jdk_return_type`] puts it back where the annotations
/// leave it open.
pub(super) fn platform_or_known(written: String, library: bool) -> String {
    if library {
        written.trim_end_matches('!').to_owned()
    } else {
        written
    }
}

/// A Java collection type the Kotlin LSP writes as either of its two Kotlin
/// types: `(Mutable)List<JsonNode!>!` for `List<JsonNode>`.
fn mixed_mutability(java: &str) -> Option<String> {
    let (name, rest) = java.trim().split_once('<')?;
    let name = name.trim();
    if !matches!(name, "List" | "Set" | "Collection" | "Iterable" | "Iterator" | "ListIterator") {
        return None;
    }
    let inner = rest.strip_suffix('>')?;
    let element = java_hover::kotlin_type(&format!("Iterator<{inner}>"));
    let element = element
        .strip_prefix("(Mutable)Iterator<")
        .or_else(|| element.strip_prefix("MutableIterator<"))?
        .strip_suffix(">!")?;
    Some(format!("(Mutable){name}<{element}>!"))
}

/// What [`mixed_mutability`] changes in a Java method's Kotlin signature:
/// the parameters (text javak writes, text to write) and the return type.
/// `None` when it changes nothing.
type Rewrites = Vec<(String, String)>;

fn mixed_mutability_signature(method: &Syn) -> Option<(Rewrites, Option<String>)> {
    let mut parameters = Vec::new();
    for parameter in &method.child("parameters")?.children {
        if parameter.kind != "formal_parameter" {
            continue;
        }
        let written = parameter.child("type")?.text.clone();
        if let Some(mixed) = mixed_mutability(&written) {
            parameters.push((format!(": {}", java_hover::kotlin_type(&written)), format!(": {mixed}")));
        }
    }
    let returned = method.child("type").and_then(|returned| mixed_mutability(&returned.text));
    (!parameters.is_empty() || returned.is_some()).then_some((parameters, returned))
}

/// A Java type as the Java source writes it (`Iterator<Map.Entry<String, Holder>>`).
fn java_text(written: &Type) -> String {
    let name = match &written.qualifier {
        Some(outer) if outer.starts_with(char::is_uppercase) => format!("{outer}.{}", written.name),
        _ => written.name.clone(),
    };
    if written.arguments.is_empty() {
        return name;
    }
    let inner: Vec<String> = written.arguments.iter().map(java_text).collect();
    format!("{name}<{}>", inner.join(", "))
}

/// A Java type of mixed mutability as the Kotlin LSP writes it inside the
/// arguments of a platform type (`(Mutable)Map.(Mutable)Entry<String!, Holder!>!`).
fn platform_element(written: &Type) -> Option<String> {
    // The element as an `Iterator` over it writes it.
    java_hover::kotlin_type(&format!("Iterator<{}>", java_text(written)))
        .strip_prefix("(Mutable)Iterator<")
        .and_then(|element| element.strip_suffix(">!"))
        .map(str::to_owned)
}

/// What a Kotlin receiver (`Sequence<Entry<String, Holder>>`) holds of
/// Java types, written as the Kotlin LSP writes them in an item: pairs of
/// the text javak writes and the text to write instead, for each argument
/// that comes from a Java signature and is a platform type of mixed
/// mutability.
pub(super) fn platform_argument_rewrites(receiver: &Type) -> Vec<(String, String)> {
    let mut rewrites = Vec::new();
    for argument in receiver.arguments.iter().filter(|argument| argument.platform) {
        let Some(platform) = platform_element(argument) else {
            continue;
        };
        let element = kotlin_written(argument);
        rewrites.push((format!("{element}?"), format!("{}?", platform.trim_end_matches('!'))));
        rewrites.push((format!("{element}!"), platform.clone()));
        rewrites.push((element, platform));
    }
    rewrites
}

/// What the Kotlin LSP writes for a Java receiver whose class Kotlin maps
/// (`java` is the receiver as the Java source writes it, `mapped` the
/// Kotlin type that stands for it) when it is a platform type of mixed
/// mutability, `(Mutable)Iterator<(Mutable)Map.(Mutable)Entry<String!, Holder!>!>!`:
/// pairs of the text javak writes for the receiver and for its type
/// arguments, and the text to write instead, longest first. Empty for a
/// receiver written the same way (`MutableIterator<String!>!` is left alone).
pub(super) fn platform_rewrites(java: &Type, mapped: &Type) -> Vec<(String, String)> {
    let mut rewrites = Vec::new();
    let platform = java_hover::kotlin_type(&java_text(java));
    if !platform.contains("(Mutable)") {
        return rewrites;
    }
    let receiver = kotlin_written(mapped);
    rewrites.push((format!("{receiver}?"), format!("{}?", platform.trim_end_matches('!'))));
    rewrites.push((receiver, platform));
    for (argument, written) in mapped.arguments.iter().zip(&java.arguments) {
        let Some(platform) = platform_element(written) else {
            continue;
        };
        let element = kotlin_written(argument);
        // Kotlin writes no `!` after the consumer of such an element.
        rewrites.push((format!("Consumer<in {element}!>!"), format!("Consumer<in {platform}>")));
        rewrites.push((format!("{element}!"), platform.clone()));
        rewrites.push((element, platform));
    }
    rewrites
}

/// Adds Kotlin's own `Throwable` to the family of a value that has the JDK
/// `Throwable` above it and not Kotlin's: Kotlin maps the JDK class to its
/// own, which declares `message` and `cause`. It comes before the JDK class.
pub(super) fn add_kotlin_throwable<'a>(world: &'a Snapshot, from: &'a FileView, family: &mut Vec<Found<'a>>) {
    let package = |class: &Found<'_>| crate::feature::semantic::package_of(world, class.file);
    let named = |class: &Found<'_>, package_name: &str| {
        class.name.text == "Throwable" && package(class).as_deref() == Some(package_name)
    };
    if family.iter().any(|class| named(class, "kotlin")) {
        return;
    }
    if let Some(at) = family.iter().position(|class| named(class, "java.lang"))
        && let Some(kotlin) = world.type_named("kotlin.Throwable", from)
        && named(&kotlin, "kotlin")
    {
        family.insert(at, kotlin);
    }
}

/// Whether a property of the receiver's class, Kotlin's or a Java getter's
/// (`stackTrace` of `getStackTrace()`), is listed as `label` already: it
/// hides an extension property of that name.
pub(super) fn shadowed_by_a_member_property(entries: &[Entry], label: &str) -> bool {
    entries
        .iter()
        .any(|entry| entry.key.group != 2 && entry.item.label == label && !entry.item.detail.starts_with('('))
}

/// Where the members of a class of the receiver's family rank: by the
/// class's place. Kotlin's `Throwable` and the JDK's are one class to the
/// Kotlin LSP, whose members come right before the extensions of the
/// receiver's supertypes.
pub(super) fn member_rank(world: &Snapshot, class: &Found<'_>, class_index: usize) -> usize {
    const BEFORE_SUPERTYPE_EXTENSIONS: usize = 4;
    let throwable = class.file.library
        && class.name.text == "Throwable"
        && matches!(
            crate::feature::semantic::package_of(world, class.file).as_deref(),
            Some("java.lang" | "kotlin")
        );
    if throwable { BEFORE_SUPERTYPE_EXTENSIONS } else { class_index * 2 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_override_of_an_any_member_is_the_class_s_own() {
        assert!(overrides_any_member("java.io", "File", "hashCode", false));
        assert!(!overrides_any_member("java.lang", "Object", "hashCode", false));
        assert!(!overrides_any_member("java.io", "File", "hashCode", true));
    }
}
