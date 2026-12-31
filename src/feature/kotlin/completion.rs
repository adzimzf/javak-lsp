//! What the Kotlin LSP offers after the `.` of a value: its members, then
//! the extensions it has, each as the Kotlin LSP words and orders it.
//!
//! The declarations are read from the file as the grammar parses it (see
//! [`super::hover`]), the types they mention with what the receiver's type
//! arguments stand for written in.

use std::cmp::Reverse;
use std::collections::HashMap;

use tower_lsp::lsp_types::Url;

use super::hover::{
    Declaration, Snippet, anonymous_function_types, is_type_node, modifiers_with,
    parameter_list_with, type_text,
};
use super::aliases;
use super::extension_bounds::{argument_bounds_hold, receiver_bound_holds, receiver_text};
use crate::interop;
use crate::feature::semantic::{same_module, type_parameter_names};
use super::inference::{self, Written, kotlin_written, substitute};
use super::java_hover;
use super::java_members::{JavaMembers, java_arity, java_class_members, add_kotlin_throwable, member_rank, shadowed_by_a_member_property, mapped_java_members, platform_argument_rewrites, platform_rewrites};
use super::java_method;
use super::nested_names;
use super::ranking::{self, Key};
use super::receiver_values;
pub(super) use super::ranking::match_tier;
pub use super::completion_docs::documentation;
use crate::feature::completion::member_site;
use crate::feature::semantic::{
    ExtensionCandidate, FileView, Found, Snapshot, Type, members_of,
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

pub(super) struct Entry {
    pub(super) key: Key,
    pub(super) item: Item,
    /// The names what is typed is matched against: the label, and for a
    /// property made of a Java getter also the getter's own name
    /// (`getAbs` finds `absolutePath`).
    pub(super) matched: Vec<String>,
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

/// Where the `invoke` of a function type is declared: no file holds it, so
/// the documentation is told of by [`documentation`] from the arity, which
/// the position carries in its line.
pub(super) fn builtin_invoke_uri() -> Url {
    Url::parse(super::completion_docs::BUILTIN_INVOKE).expect("a valid address")
}

/// Whether `name` is a Kotlin `object`.
fn names_an_object(world: &Snapshot, file: &FileView, name: &str) -> bool {
    world
        .file(&file.uri)
        .and_then(|probe_file| world.type_named(name, probe_file))
        .is_some_and(|owner| {
            owner.file.language == Language::Kotlin
                && owner.node.children.iter().any(|child| child.kind == "object")
        })
}

/// The items after the `.` at `at` of a value, in the order to list them;
/// none when the cursor is not after one.
pub fn member_items(snapshot: &Snapshot, file: &FileView, at: Position) -> Option<Vec<Item>> {
    let mut site = member_site(snapshot, file, at)?;
    let world = &site.world;
    // The name of a Kotlin `object` is a value too: its members are listed
    // as those of an instance, not as static ones.
    if site.names_type && !names_an_object(world, file, &site.receiver.name) {
        return static_items(&site, file, at);
    }
    // What the place wants is ranked by the type of a value, not of a name.
    site.expected = site.expected.take().filter(|_| !site.names_type);
    let mut receiver = crate::feature::features(file.language).receiver_type(&site.receiver);
    let probe_file = world.file(&file.uri)?;
    nested_names::qualify(world, probe_file, &type_parameters_at(probe_file, at), &mut receiver);
    let mut platform: Vec<(String, String)> = Vec::new();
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
            platform = platform_rewrites(&receiver, &mapped);
            receiver = mapped;
            family = mapped_family;
        }
    }
    // The arguments of a Kotlin receiver that come from a Java signature.
    let argument_platform = platform_argument_rewrites(&receiver);
    // A value of a type parameter whose bound is a Kotlin type lists what
    // the bound declares after its extensions; what `Any` declares stays
    // with the members. The members of a Java bound (`CharSequence`,
    // `JsonNode`) are ranked with them, by how their names match.
    let java_bound = family
        .first()
        .is_some_and(|head| head.file.language == Language::Java);
    // A type parameter bounded by a Kotlin type that the JDK adds members to
    // (`CharSequence`: `chars()`) lists the Kotlin members with those, ranked
    // by how their names match.
    let java_twin = family.first().is_some_and(|head| {
        type_parameters_at(probe_file, at).contains(&receiver.name)
            && crate::feature::semantic::package_of(world, head.file).as_deref() != Some("kotlin.collections")
            && interop::mapped_java_collection(
                &crate::feature::semantic::package_of(world, head.file).unwrap_or_default(),
                &head.name.text,
            )
            .is_some()
    });
    let bound_group = if !java_bound
        && !java_twin
        && world.builtin_family(&receiver, probe_file).is_empty()
    {
        3
    } else {
        1
    };
    if !family.iter().any(|class| class.name.text == "Any")
        && let Some(any) = world.type_named("Any", probe_file)
    {
        family.push(any);
    }
    add_kotlin_throwable(world, probe_file, &mut family);
    let by_bound_name = type_parameters_at(probe_file, at).contains(&receiver.name);
    let mut sources = Sources::default();
    let operators = operators_of(&family, &mut sources);
    // A value of a function type is an instance of `FunctionN` (which the
    // stdlib sources do not hold) and `Function`: both come before `Any`.
    let function = (family.len() == 1 && family[0].name.text == "Any")
        .then(|| crate::feature::semantic::function_signature(&receiver.name))
        .flatten();
    let function_tiers = if function.is_some() { 2 } else { 0 };
    // The extensions of the value write its type without the parameter names.
    receiver.name = crate::feature::semantic::without_parameter_names(&receiver.name);
    let any_index = function_tiers
        + family
            .iter()
            .position(|class| class.name.text == "Any")
            .unwrap_or(family.len());
    let mut entries: Vec<Entry> = Vec::new();
    let mut member_names: Vec<(String, usize)> = Vec::new();
    let mut signatures: Vec<(String, String)> = Vec::new();
    // Java members that take a functional interface: an extension of the
    // same name that takes a Kotlin function stays listed beside them.
    let mut sam_names: Vec<(String, usize)> = Vec::new();
    let mut java_parameters = Vec::new();
    let mut properties: Vec<(String, usize)> = Vec::new();
    for (class_index, class) in family.iter().enumerate() {
        if class.file.language == Language::Java {
            let mut listed = JavaMembers {
                entries: &mut entries,
                member_names: &mut member_names,
                sam_names: &mut sam_names,
                java_parameters: &mut java_parameters,
                by_name: type_parameters_at(probe_file, at).contains(&receiver.name),
            };
            // What a Java class that Kotlin maps adds to a Java class
            // above the receiver (`forEach` of the `Iterable` of
            // `JsonNode`) is listed after the extensions.
            let group = if class_index > 0
                && interop::adds_after_extensions(
                    &crate::feature::semantic::package_of(world, class.file).unwrap_or_default(),
                    &class.name.text,
                ) {
                3
            } else {
                bound_group
            };
            java_class_members(world, probe_file, class, class_index, group, &site.prefix, &mut listed);
            continue;
        }
        // The Kotlin LSP lists what a mixed-mutability Java receiver has from
        // the Java class (no kind), after the extensions.
        let platform_class = !platform.is_empty() && class.name.text != "Any";
        if platform_class && !has_operators(class, &operators) {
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
            // Of the Kotlin class behind a Java receiver, the Kotlin LSP
            // lists only the operators (`hasNext()`) as Kotlin members; the
            // rest it lists as the Java class's, with no kind.
            if platform_class
                && !modifiers_with(declaration.node, &[], class.file.library)
                    .words
                    .iter()
                    .any(|word| word == "operator")
            {
                continue;
            }
            let found = Found {
                file: class.file,
                node: member,
                name,
                bindings: class.bindings.clone(),
            };
            let written = inference::member_written(class, &class.bindings);
            let Some(mut item) = render(world, &found, &declaration, &written, false) else {
                continue;
            };
            let overrides = modifiers_with(declaration.node, &[], class.file.library)
                .words
                .iter()
                .any(|word| word == "override");
            // Of the project's own classes, the Kotlin LSP lists what the
            // receiver's class introduces, then what it overrides and what it
            // inherits from any depth, each in one run by name.
            let declared = !class.file.library && class.name.text != "Any";
            let introduced = Reverse(ranking::introduced_run(declared, class_index, by_bound_name, overrides));
            // Of those, it lists the ones declared in the package of the
            // call first, and a deprecated member at the end of its run.
            let away = declared && world.package(class.file) != world.package(probe_file);
            let retired = is_deprecated(&declaration);
            let standing = |entry: &mut Entry| {
                (entry.key.introduced, entry.key.away, entry.key.retired) = (introduced, away, retired);
            };
            let first = entries.len();
            if property {
                if member.kind == "formal_parameter" && !class.file.library {
                    item.kind = Some(Kind::Variable);
                }
                // A property a class overrides is listed once, with the
                // KDoc of the class that overrides it: the one of a
                // supertype (`Collection.size`) is not its own.
                if properties.iter().any(|(label, owner)| *label == item.label && *owner < class_index) {
                    continue;
                }
                properties.push((item.label.clone(), class_index));
                let rank = if declared { 0 } else { member_rank(world, class, class_index) };
                push(&mut entries, 0, rank, &site.prefix, item, (0, 0), 0);
                entries[first..].iter_mut().for_each(standing);
                continue;
            }
            let arity = parameter_count(&declaration);
            // Beside the declared type a smart cast keeps, a member of the
            // narrowed type that takes other types is another member.
            let listed = if receiver.also.is_some() {
                signatures.contains(&(item.label.clone(), item.detail.clone()))
            } else {
                member_names.contains(&(item.label.clone(), arity))
            };
            if class_index > 0 && listed {
                continue;
            }
            signatures.push((item.label.clone(), item.detail.clone()));
            member_names.push((item.label.clone(), arity));
            // An override of an operator is one, written so or not
            // (`override fun iterator()` of `Collection`).
            if item.kind == Some(Kind::Method) && overrides && operators.contains(&(item.label.clone(), arity)) {
                item.kind = Some(Kind::Operator);
            }
            let (group, rank) = if platform_class {
                // Listed with the Java members, after the extensions.
                (3, (any_index * 2).saturating_sub(1))
            } else if class.name.text == "Any" && java_bound && by_bound_name {
                // Of a type parameter's Java bound, `Any`'s members are
                // ranked by name with the bound's.
                (1, 0)
            } else if java_twin && class.name.text == "Any" {
                (1, (any_index * 2).saturating_sub(1))
            } else if declared {
                (1, 0)
            } else if class.name.text == "Any" || !class.file.library {
                (1, (class_index + function_tiers) * 2)
            } else if overrides {
                // The Kotlin LSP lists a library member that only overrides
                // one (`List.contains`) with `Any`'s, in one run by name.
                (1, any_index * 2)
            } else if java_twin {
                (bound_group, (any_index * 2).saturating_sub(1))
            } else {
                // Of a type parameter's bound, the Java members of the class
                // Kotlin maps come before what the bound declares.
                (bound_group, class_index * 2 + usize::from(by_bound_name && bound_group == 3))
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
                    rank,
                    &site.prefix,
                    bracketed,
                    &declaration,
                );
            }
            // A member whose last parameter is a function is listed as the
            // `{ … }` call too, before the one with parentheses.
            if let Some(variant) =
                lambda_variant(world, &found, &declaration, &item, &written, &[], "")
            {
                let length = (parameter_count(&declaration), item.detail.len());
                push(&mut entries, group, rank, &site.prefix, variant, length, 0);
            }
            push_function(
                &mut entries,
                group,
                rank,
                &site.prefix,
                item,
                &declaration,
            );
            entries[first..].iter_mut().for_each(standing);
        }
    }
    if let Some((parameters, result)) = function {
        let written = parameters.join(", ");
        let invoke = Item {
            label: "invoke".to_owned(),
            detail: format!("({written})"),
            description: result,
            kind: Some(Kind::Operator),
            declaration: Some((builtin_invoke_uri(), Position { line: parameters.len() as u32, column: 0 })),
            documented: true,
        };
        member_names.push(("invoke".to_owned(), parameters.len()));
        let length = (parameters.len(), invoke.detail.len());
        let called = Item { label: "()".to_owned(), ..invoke.clone() };
        push(&mut entries, 1, 0, &site.prefix, called, length, 1);
        push(&mut entries, 1, 0, &site.prefix, invoke, length, 1);
    }
    // What the Java classes the Kotlin collections stand for add, after
    // the Kotlin members and before those of `Any`.
    for mut item in mapped_java_members(world, probe_file, &family, &mut member_names, &mut sam_names, &site.prefix) {
        // On a `Collection` itself the Kotlin LSP lists `stream()` and
        // `parallelStream()` right after the extension properties
        // (`javaClass`), before the members Kotlin declares.
        if interop::is_kotlin_stream_member(&item.label)
            && platform.is_empty()
            && family.first().is_some_and(|head| head.name.text == "Collection")
        {
            push(&mut entries, 0, 10, &site.prefix, item, (0, 0), 1);
            continue;
        }
        // What the Java class of a mapped Kotlin bound adds is listed with the
        // members, ranked by how its name matches, as the Kotlin LSP does.
        let after_extensions = by_bound_name && bound_group == 3;
        let group = if platform.is_empty() && !after_extensions { 1 } else { 3 };
        let rank = if after_extensions { 0 } else { (any_index * 2).saturating_sub(1) };
        // Of a type parameter's bound, a type argument that is a type
        // parameter in scope is written without `!` in what the member gives
        // back (`Spliterator<E>`).
        if after_extensions {
            for parameter in type_parameters_at(probe_file, at) {
                item.description = item.description.replace(&format!("<{parameter}!>"), &format!("<{parameter}>"));
            }
        }
        push(&mut entries, group, rank, &site.prefix, item, (0, 0), 1);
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
    let values = receiver_values::Site { world, file: probe_file, at, receiver: &receiver, family: &family, prefix: &site.prefix };
    receiver_values::add(&mut entries, &member_names, &values);
    let scope_parameters = type_parameters_at(probe_file, at);
    let unbounded = unbounded_type_parameters(probe_file, at);
    let candidates = world.extension_candidates(&receiver, probe_file, at);
    // The place of a type parameter or `Any` receiver in a candidate's rank.
    let family_size = world.family_at(&receiver, probe_file, at).len().max(1);
    // An untyped `val x = …` (`var` in the tree) wants no type.
    if let Some(expected) = &mut site.expected {
        nested_names::qualify(world, probe_file, &scope_parameters, expected);
    }
    let wanted = site.expected.as_ref().map(kotlin_written).filter(|wanted| wanted != "var");
    let path = crate::feature::semantic::path_to(&probe_file.tree, at);
    let lambda_at = path
        .iter()
        .rposition(|node| matches!(node.kind.as_str(), "lambda_literal" | "lambda_expression"));
    // A `when` condition inside the lambda is wanted as a `Boolean` itself,
    // not as what the enclosing declaration returns.
    let in_condition = lambda_at.is_some_and(|lambda| {
        path[lambda..].iter().any(|node| {
            node.kind == "when_entry"
                && node
                    .child("condition")
                    .is_some_and(|condition| condition.covers(at))
        })
    });
    let in_lambda = lambda_at.is_some();
    let untyped_condition = ranking::in_subjectless_when_condition(&path, at);
    // A `val x = …` inside the lambda is not its result: nothing wants the
    // lambda's type there.
    let in_initializer = lambda_at.is_some_and(|lambda| {
        path[lambda..].iter().any(|node| node.kind == "local_variable_declaration")
    });
    // A member in the middle of a chain (`items.m { … }.all { … }`) is
    // ranked by the type of the whole chain only where that is `Boolean`.
    let in_chain = |kind: &str| matches!(kind, "field_access" | "method_invocation");
    let mid_chain = path.len() >= 3
        && path[path.len() - 3..path.len() - 1].iter().all(|node| in_chain(&node.kind));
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
        item.description = inference::unfixed_result_arguments(&item.description, &unfixed);
        let nullable = receiver_text(&declaration).is_some_and(|text| text.ends_with('?'));
        let distance = rank;
        // Only the value's own class is ranked by how its receiver fits:
        // `filterIsInstance` of a `List` stays among the `filter*` names.
        let mut looseness = receiver_text(&declaration)
            .filter(|_| distance == 0 && !by_bound_name)
            .map_or(0, |written| ranking::looseness(&written, &receiver));
        // In a lambda an extension of a loose receiver (`List<T?>`) is ranked
        // with those of the supertypes, by name, not after the exact ones.
        let loose_in_lambda = in_lambda && looseness > 0;
        if loose_in_lambda {
            looseness = 0;
        }
        // An extension of the nullable own class (`List<T>?`) is ranked with
        // those of the supertypes.
        // The bound of a type parameter receiver is a supertype of the
        // value, not its own class (`Comparable` ranks with `File`).
        let base = ranking::receiver_rank(rank, family_size).max(usize::from(by_bound_name));
        let rank = base * 2;
        // The place's type ranks the extensions of a class. `Unit` wants
        // nothing, and an extension of any value (`let`) is not weighed.
        // A type parameter of the place (`E`) is no type to weigh by: the
        // Kotlin LSP lists the extensions by name then.
        let weighed = wanted.as_deref().filter(|wanted| {
            !in_condition
                && !untyped_condition
                && *wanted != "Unit"
                && rank < 4
                && (!mid_chain || *wanted == "Boolean")
                && !scope_parameters.iter().any(|parameter| parameter == wanted)
        });
        // In a lambda whose result type weighs them, the extensions of the
        // nullable own class are ranked with the others of it by name.
        // A lambda whose result nothing wants (`let { it.m }`, `R` unbound)
        // does not rank a nullable receiver apart: the names stay in order.
        let open_lambda = in_lambda && !in_initializer && wanted.is_none();
        let rank = if (weighed.is_some() && in_lambda) || open_lambda { rank } else { base.max(usize::from((nullable || loose_in_lambda) && distance == 0)) * 2 };
        let fit = match weighed {
            Some(wanted) => ranking::fit(world, probe_file, at, &declaration, &found.bindings, &item.description, wanted),
            None => 0,
        };
        let package = crate::feature::semantic::package_of(world, found.file).unwrap_or_default();
        // A receiver that is a type alias is followed by what it stands for
        // (`for Appendable /* = Appendable */`), as a parameter is.
        let receiver = aliases::with_expansion(world, found.file, &nested_names::with_outer_types(world, &found, &receiver_text(&declaration).unwrap_or_default()));
        let suffix = format!(" for {receiver} in {package}");
        item.detail.push_str(&suffix);
        if property {
            if shadowed_by_a_member_property(&entries, &item.label) { continue; }
            let first = entries.len();
            push(&mut entries, 0, rank * 2 + 1, &site.prefix, item, (0, 0), 0);
            for entry in &mut entries[first..] {
                entry.key.unimported = unimported;
            }
            continue;
        }
        // A member of the same name and arity hides the extension, unless a call
        // by name can reach it (`subSequence(start = 1)`) or the receiver has a `*`.
        let count = parameter_count(&declaration);
        let key = (item.label.clone(), count);
        // A `vararg` extension is another call than the member of its arity.
        let apart = || super::named_parameters::named_apart_from_members(&entries, &item, count);
        if member_names.contains(&key) && !sam_names.contains(&key) && !item.detail.contains("vararg ") && !receiver.contains('*') && !apart() { continue; }
        let variant = lambda_variant(world, &found, &declaration, &item, &written, &unfixed, suffix.as_str());
        let length = (count, item.detail.len());
        let first = entries.len();
        // The `{ … }` call of an extension that a Java member already lists
        // the same way (`forEach { action: (JsonNode!) -> Unit }` of the
        // Java `Iterable`) is that member's, not listed twice.
        let variant = variant.filter(|variant| {
            let written = variant.detail.split_once(" for ").map_or("", |(written, _)| written);
            !entries.iter().any(|entry| {
                entry.item.label == variant.label
                    && entry.item.kind.is_none()
                    && entry.item.detail == written
            })
        });
        if let Some(variant) = variant {
            push(&mut entries, 2, rank, &site.prefix, variant, length, 0);
        }
        push(&mut entries, 2, rank, &site.prefix, item, length, 1);
        for entry in &mut entries[first..] {
            entry.key.fit = fit;
            entry.key.unfitted = weighed.is_some() && fit != 0;
            entry.key.nullable = nullable && weighed.is_none() && !in_condition && !in_lambda;
            if base == 2 { entry.key.nullable_generic = Reverse(entry.key.nullable); entry.key.generic_tier = u8::from(found.file.library) + 2 * u8::from(unimported); }
            entry.key.looseness = looseness;
            entry.key.distance = distance;
            entry.key.unimported = unimported;
            entry.key.written = entry.item.detail.clone();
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
            entry.key.exact_java = !untyped_condition && java && entry.item.description == *wanted;
            // A property is split by its type too.
            entry.key.split.1 = !untyped_condition
                && entry.key.group == 0
                && (entry.item.detail.starts_with(" (from ") || matches!(entry.item.kind, Some(Kind::Property | Kind::Variable)))
                && entry.item.description.trim_end_matches('!') != wanted;
            entry.key.unwanted = entry.key.group == 1
                && !untyped_condition
                && !matches!(entry.item.label.as_str(), "[]" | "()")
                && aliases::without_expansion(&entry.item.description) != *wanted
                && !(java && entry.item.description.strip_suffix('!') == Some(wanted.as_str()));
            // The rank of a member of group 1 is how its name matches.
            entry.key.unwanted_operator = entry.key.unwanted
                && entry.key.rank == 2
                && entry.item.kind == Some(Kind::Operator);
            // In a condition of a `when` with a subject the Kotlin LSP files
            // the members of `Any` (`equals`) and the operators the class only
            // inherits (`iterator`) as unwanted, in one alphabetical group.
            if (in_condition || in_lambda) && !untyped_condition && entry.key.group == 1 {
                let any_tier = any_index as u8 * 2;
                if entry.key.tier == any_tier {
                    entry.key.unwanted = true;
                } else if in_condition && entry.key.unwanted && entry.item.kind == Some(Kind::Operator) && entry.key.tier < any_tier {
                    entry.key.tier = any_tier;
                }
            }
        }
    }
    // Where the place wants no type, a Kotlin member of the receiver's own
    // class matched inside its name is listed before the members of `Any`
    // matched from their start (`iterator()` and `subList()` before
    // `toString()` for `t`).
    for entry in &mut entries {
        if (wanted.is_none() || (in_lambda && !by_bound_name))
            && entry.key.group == 1
            && entry.key.rank == 2
            && entry.item.kind.is_some()
            && entry.key.tier < any_index as u8 * 2
        {
            entry.key.rank = 0;
        }
    }
    for entry in &mut entries {
        for (written, platform) in platform.iter().chain(&argument_platform) {
            entry.item.description = entry.item.description.replace(written, platform);
            entry.item.detail = entry.item.detail.replace(written, platform);
        }
    }
    entries.retain(|entry| {
        entry
            .matched
            .iter()
            .any(|name| match_tier(name, &site.prefix).is_some())
    });
    // A value that may be null has no member a plain `.` can call: the
    // Kotlin LSP lists its extensions first, then its members.
    if receiver.nullable {
        for entry in &mut entries {
            if entry.key.group == 1 {
                entry.key.group = 3;
            }
        }
    }
    let enclosing = ranking::enclosing_scope_function(&path);
    for entry in &mut entries {
        entry.key.enclosing = Reverse(enclosing == Some(entry.item.label.as_str())
            && entry.item.detail.ends_with(" in kotlin"));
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
                                && ranking::hides_receiver(receiver, entry.item.detail.split_once(" for ").map_or("", |(_, r)| r))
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

/// The setters of a Java class that Kotlin pairs with one of its getters
/// into one property: the setter of the getter's name
/// ([`interop::setter_of_getter`]) that takes one value of the type the
/// getter returns and returns nothing. Only the members `shown` keeps (by
/// their modifiers) count.
pub(super) fn paired_setters(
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
pub(super) fn annotated_detail(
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
        java_method::jdk_parameters(world, class, member, detail, &show, false)
    } else {
        show(detail)
    }
}

/// `Consumer<in T>` of a Java method as `Consumer<in T!>`, where `T` is a
/// type parameter `standing` gives a type: the type that stands for it is a
/// platform type, as `Iterator<T!>` has it. A bound written as a class stays
/// as it is.
pub(super) fn platform_variances(detail: &str, standing: &Written) -> String {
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
pub(super) fn sam_variant(world: &Snapshot, from: &FileView, item: &Item, arity: usize) -> Option<Item> {
    if arity != 1 || item.detail.starts_with("(vararg ") {
        return None;
    }
    let parameter = item.detail.strip_prefix('(')?.strip_suffix(')')?;
    let (name, written) = parameter.split_once(": ")?;
    let function = aliases::function_type_of(world, from, written.trim_end_matches('?').trim_end_matches('!'))?;
    // A parameter written without a platform `!` (`@NotNull`) has none in
    // the function type either. A `@Nullable` one (`FileFilter?`) says
    // nothing of what its method takes.
    let function = if written.contains('!') || written.ends_with('?') {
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

/// Whether the class declares a member listed in `operators`.
fn has_operators(class: &Found<'_>, operators: &[(String, usize)]) -> bool {
    members_of(class.node)
        .iter()
        .any(|(_, name)| operators.iter().any(|(operator, _)| *operator == name.text))
}

/// How many value parameters a function declares.
fn parameter_count(declaration: &Declaration<'_>) -> usize {
    declaration
        .node
        .first("function_value_parameters")
        .map_or(0, |parameters| parameters.all("parameter").count())
}

pub(super) fn push(
    entries: &mut Vec<Entry>,
    group: u8,
    rank: usize,
    prefix: &str,
    item: Item,
    length: (usize, usize),
    lambda: u8,
) {
    // The Kotlin LSP also matches a property by its JVM getter:
    // `g` finds `elements` (`getElements`). An extension property (its
    // detail names the receiver) has no getter of its own on the receiver.
    let mut matched = vec![item.label.clone()];
    if matches!(item.kind, Some(Kind::Property | Kind::Variable))
        && item.detail.is_empty()
        && let Some(getter) = interop::kotlin_getter(&item.label)
    {
        matched.push(getter);
    }
    let Some(tier) = matched.iter().filter_map(|name| match_tier(name, prefix)).min() else {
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
        matched,
        item,
    });
}

pub(super) fn push_function(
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
pub(super) fn visible(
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

/// `{ block: (T) -> Unit }` of a function whose last parameter is a
/// function and the others have defaults.
fn lambda_variant(
    snapshot: &Snapshot,
    found: &Found<'_>,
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
        let function = aliases::sam_function_type(snapshot, found, &written_type)?;
        let detail = format!(" {{ {name}: {function} }}{suffix}");
        return Some(Item {
            detail: nested_names::with_outer_types(snapshot, found, &detail),
            ..item.clone()
        });
    }
    let listed = anonymous_function_types(&format!("{name}: {}", type_text(parameter_type)));
    let listed = inference::unfixed_results(&substitute(&listed, written), unfixed);
    let detail = format!(" {{ {listed} }}{suffix}");
    Some(Item {
        detail: nested_names::with_outer_types(snapshot, found, &detail),
        ..item.clone()
    })
}

/// Whether the value of an expression body is a chain with a `?.` in it.
fn ends_in_safe_call(node: &Syn) -> bool {
    node.children.iter().any(|child| {
        child.text == "?."
            || (matches!(child.kind.as_str(), "navigation_expression" | "call_expression")
                && ends_in_safe_call(child))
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
    let item = as_declared(snapshot, found, declaration, written, extension)?;
    Some(Item {
        detail: nested_names::with_outer_types(snapshot, found, &item.detail),
        description: nested_names::with_outer_types(snapshot, found, &item.description),
        ..item
    })
}

/// [`render`], with each type named as the declaration writes it.
fn as_declared(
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
                        snapshot.type_of_declaration(found).map(|inferred| {
                            // The value of `a?.b` is null when `a` is.
                            let safe = node.first("function_body").is_some_and(ends_in_safe_call);
                            kotlin_written(&Type { nullable: inferred.nullable || safe, ..inferred })
                        })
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
                // A constructor property of a library is a property.
                kind: Some(if library { Kind::Property } else { Kind::Variable }),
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
    at: Position,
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
    let mut listed: Vec<((u8, u8, bool), Item)> = Vec::new();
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
            let Some(tier) = super::ranking::static_match_tier(&name.text, &site.prefix) else {
                continue;
            };
            let (detail, description) = if is_method && !kotlin_owner {
                java_method::jdk_static_signature(world, &owner, member, &detail, &description)
            } else if !is_method && !kotlin_owner {
                let described = java_method::jdk_static_field_type(world, &owner, &name.text, &description);
                (detail, described)
            } else {
                (detail, description)
            };
            // A place that wants a type lists first what returns it.
            let fit = match (&site.expected, is_method && !kotlin_owner) {
                (Some(wanted), true) => {
                    ranking::static_fit(world, probe_file, at, member, &description, wanted)
                }
                (Some(_), false) => 2,
                _ => 0,
            };
            let goes_on = site.prefix.chars().next().is_some_and(|_| {
                name.text.to_lowercase().find(&site.prefix.to_lowercase()).is_some_and(|place| {
                    place > 0 && place + site.prefix.len() < name.text.len()
                })
            });
            let item = Item {
                label: name.text.clone(),
                detail,
                description,
                kind: kotlin_owner.then_some(Kind::Struct),
                declaration: Some((owner.file.uri.clone(), name.start)),
                documented: false,
            };
            // The `{ … }` call of a one functional-interface parameter comes first.
            if is_method && !kotlin_owner && let Some(variant) = sam_variant(world, probe_file, &item, java_arity(member)) {
                listed.push(((fit, tier, goes_on), variant));
            }
            listed.push(((fit, tier, goes_on), item));
        }
    }
    // Stable: the class's own order within a tier.
    // The Kotlin LSP lists nested Kotlin types by name within a tier.
    if kotlin_owner {
        listed.sort_by(|((_, left_tier, _), left), ((_, right_tier, _), right)| {
            (left_tier, &left.label).cmp(&(right_tier, &right.label))
        });
    } else if site.prefix.is_empty() {
        listed.sort_by_key(|((_, tier, _), _)| *tier);
    } else if site.expected.is_some() {
        // A place that wants a type: what returns it, then by how the name
        // matches (one that ends with what is typed before one that goes
        // on), then by name.
        listed.sort_by(|(left_key, left), (right_key, right)| {
            (left_key, &left.label).cmp(&(right_key, &right.label))
        });
    } else {
        // Of what is typed, the names that start with it come by name
        // (`MAX_DEPTH` before `MAX_SIZE`, the Kotlin LSP answers); the other
        // matches stay as the class declares them.
        listed.sort_by(|((_, left_tier, _), left), ((_, right_tier, _), right)| {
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
        None | Some(Kind::Variable) if item.detail.starts_with('(') => format!("{}()", item.label),
        Some(Kind::Property | Kind::Variable | Kind::Constant | Kind::Operator | Kind::Struct) | None => item.label.clone(),
        Some(Kind::Method | Kind::Function) if item.detail.starts_with(" {") => {
            format!("{} {{  }}", item.label)
        }
        Some(Kind::Method | Kind::Function) => format!("{}()", item.label),
    }
}

#[cfg(test)]
#[path = "extension_hiding_tests.rs"]
mod extension_hiding_tests;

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

    #[test]
    fn an_extension_writes_a_function_type_without_its_parameter_names() {
        let source = "package demo\nclass Item\nfun <T> T.keep(): T = this\n\
            fun render(value: (name: Item) -> String) {\n    value.ke\n}\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let at = Position { line: 4, column: 12 };
        let items = super::member_items(&snapshot, file, at).unwrap();
        let keep = items.iter().find(|item| item.label == "keep").unwrap();
        assert_eq!(keep.description, "(Item) -> String");
    }

    #[test]
    fn the_scope_function_of_the_lambda_comes_first_where_it_is_the_result() {
        let names = |body: &str| {
            let source = format!(
                "package kotlin\nclass Item\nfun <T> T.also(): T = this\nfun <T> T.let(): T = this\n\
                 fun <T> T.run(): T = this\nfun use(item: Item) {{\n{body}\n}}\n"
            );
            let indexer = Indexer::new();
            let uri = Url::parse("file:///work/Main.kt").unwrap();
            indexer.open(uri.clone(), source.clone(), Language::Kotlin);
            let snapshot = indexer.snapshot();
            let file = snapshot.file(&uri).unwrap();
            let line = source.lines().position(|line| line.contains("item.")).unwrap();
            let column = source.lines().nth(line).unwrap().rfind("item.").unwrap() + 5;
            let at = Position { line: line as u32, column: column as u32 };
            let items = super::member_items(&snapshot, file, at).unwrap();
            let labels = items.iter().map(|item| item.label.clone());
            labels.filter(|label| ["also", "let", "run"].contains(&label.as_str())).collect::<Vec<_>>()
        };
        assert_eq!(names("item.let { n -> item. }"), ["let", "also", "run"]);
        assert_eq!(names("item.run { item. }"), ["run", "also", "let"]);
        assert_eq!(names("item.also { item. }"), ["also", "let", "run"]);
        assert_eq!(names("item.run {\nitem.\nitem\n}"), ["also", "let", "run"]);
    }

    #[test]
    fn own_members_come_before_inherited_and_overridden_ones() {
        let source = "interface Base {\n    fun aRun() {}\n    fun dRun()\n}\n\
            class Impl : Base {\n    val zeta = 1\n    override fun dRun() {}\n    fun zRun() {}\n}\n\
            fun use(impl: Impl) {\n    impl.run\n}\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let at = Position { line: 10, column: 12 };
        let items = super::member_items(&snapshot, file, at).unwrap();
        let names: Vec<&str> = items.iter().map(|item| item.label.as_str()).collect();
        let place = |name: &str| names.iter().position(|label| *label == name).unwrap();
        assert!(place("zRun") < place("aRun") && place("aRun") < place("dRun"), "{names:?}");
    }
}
