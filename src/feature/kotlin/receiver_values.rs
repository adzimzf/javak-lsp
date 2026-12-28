//! A local value or parameter of a function type with a receiver
//! (`block: Builder.() -> Unit`), offered after the `.` of a value, as the
//! Kotlin LSP does.
//!
//! Kotlin specification, overload resolution: such a value is called as
//! `x.block()`, so it stands beside the extensions of `x`. A value of a
//! function type with no receiver (`(Builder) -> Unit`) cannot be called so.

use super::completion::{Entry, Item, Kind, push};
use super::inference::split_type;
use super::nested_names;
use super::ranking;
use crate::feature::semantic::{
    FileView, Found, Snapshot, Type, receiver_function, type_of_node,
};
use crate::parser::{Position, Syn};

/// The group of the extensions that the Kotlin LSP lists before the members.
const GROUP: u8 = 0;
/// After the extension properties of any value (`javaClass`): the rank of a
/// value whose receiver does not take the value before the `.`.
const UNRELATED: usize = 11;

/// What is written before the `.`.
pub(super) struct Site<'s, 'a> {
    pub(super) world: &'a Snapshot,
    pub(super) file: &'a FileView,
    pub(super) at: Position,
    pub(super) receiver: &'s Type,
    pub(super) family: &'s [Found<'a>],
    pub(super) prefix: &'s str,
}

/// Adds to `entries` the values in scope that are called on the receiver.
/// A member of the same name and arity (`member_names`) hides one.
pub(super) fn add(entries: &mut Vec<Entry>, member_names: &[(String, usize)], site: &Site<'_, '_>) {
    for name in site.world.names_in_scope(site.file, site.at) {
        let Some(found) = site.world.name_in_scope(&name, site.file, site.at) else {
            continue;
        };
        let Some(written) = declared_type(site, &found) else {
            continue;
        };
        let Some(function) = receiver_function(&written) else {
            continue;
        };
        if member_names.contains(&(name.clone(), function.parameters.len())) {
            continue;
        }
        let distance = distance(site, &function.receiver);
        let taken = nested_names::with_outer_types(site.world, &found, &function.receiver);
        let item = Item {
            label: name,
            detail: format!("({}) for {taken}", function.parameters.join(", ")),
            description: function.result,
            kind: Some(Kind::Variable),
            declaration: None,
            documented: false,
        };
        let family_size = site.family.len().max(1);
        let rank = distance.map_or(UNRELATED, |distance| ranking::receiver_rank(distance, family_size) * 2);
        let first = entries.len();
        push(entries, GROUP, rank, site.prefix, item, (function.parameters.len(), 0), 1);
        for entry in &mut entries[first..] {
            if let Some(distance) = distance {
                entry.key.distance = distance;
                entry.key.looseness = ranking::looseness(&function.receiver, site.receiver);
            }
        }
    }
}

/// The type of a local or a parameter as written, an alias replaced by what
/// it stands for. A lambda's parameter has the type the call gives it. A
/// value that may be null cannot be called, and a `val` with no written type
/// is not inferred, to keep completion fast.
fn declared_type(site: &Site<'_, '_>, found: &Found<'_>) -> Option<String> {
    let node = found.node.child("type");
    let written = match found.node.kind.as_str() {
        "variable_declaration" => site.world.type_of_declaration(found)?,
        _ => type_of_node(node?),
    };
    if written.nullable {
        return None;
    }
    if written.name.contains("->") {
        return Some(written.name);
    }
    let alias = node
        .and_then(|node| site.world.project_alias_target(&site.file.uri, node.start))
        .or_else(|| site.world.type_alias(&written.name, site.file))?;
    // The type arguments of a generic alias are not written in.
    alias.parameters.is_empty().then_some(alias.target)
}

/// How far up the receiver's family the type that the function takes is, or
/// `None` where the value before the `.` is not one of it.
fn distance(site: &Site<'_, '_>, taken: &str) -> Option<usize> {
    if site.receiver.nullable && !taken.ends_with('?') {
        return None;
    }
    let (base, arguments) = split_type(taken.trim_end_matches('?'));
    let base = base.rsplit('.').next().unwrap_or(base);
    // A type parameter has its bounds in its family, not itself.
    if base == site.receiver.name && !site.family.iter().any(|class| class.name.text == base) {
        return Some(0);
    }
    let at = site.family.iter().position(|class| class.name.text == base)?;
    let class = &site.family[at];
    let fits = arguments.iter().enumerate().all(|(index, argument)| {
        let Some(parameter) = class.node.child("type_parameters").and_then(|parameters| {
            parameters.all("type_parameter").nth(index)
        }) else {
            return true;
        };
        // A projection, or a class that declares the variance itself, takes
        // more than the one type written.
        if *argument == "*" || projected(argument) || projected(parameter.text.trim_start()) {
            return true;
        }
        name_of(parameter)
            .and_then(|parameter| class.bindings.get(parameter))
            .is_none_or(|actual| {
                let (argument, _) = split_type(argument);
                actual.name == "*" || actual.name.trim_end_matches('!') == argument.trim_end_matches('?')
            })
    });
    fits.then_some(at)
}

fn projected(written: &str) -> bool {
    written.starts_with("in ") || written.starts_with("out ")
}

/// The name a type parameter declares.
fn name_of(parameter: &Syn) -> Option<&str> {
    parameter
        .first("type_identifier")
        .or_else(|| parameter.first("identifier"))
        .map(|name| name.text.as_str())
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The values of function types offered after `b.`, in order.
    fn offered(declarations: &str, parameters: &str) -> Vec<String> {
        let source = format!("{declarations}fun run({parameters}) {{\n    b.\n}}\n");
        let line = source.lines().count() as u32 - 2;
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), source, Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let at = Position { line, column: 6 };
        crate::feature::kotlin::completion::member_items(&snapshot, file, at)
            .unwrap()
            .into_iter()
            .filter(|item| item.detail.contains(") for "))
            .map(|item| format!("{}{}", item.label, item.detail))
            .collect()
    }

    #[test]
    fn an_alias_stands_for_its_function_type() {
        let declared = "class B\ntypealias Setup = B.() -> Unit\n";
        assert_eq!(offered(declared, "setup: Setup, b: B"), ["setup() for B"]);
    }

    #[test]
    fn a_member_of_the_same_name_and_arity_hides_the_value() {
        let declared = "class B { fun go() {} }\n";
        let found = offered(declared, "go: B.() -> Unit, b: B");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_value_that_may_be_null_is_not_offered() {
        let found = offered("class B\n", "go: (B.() -> Unit)?, b: B");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn another_type_argument_does_not_take_the_receiver() {
        let declared = "class B<T>\n";
        let found = offered(declared, "other: B<Int>.() -> Unit, same: B<String>.() -> Unit, b: B<String>");
        assert_eq!(found, ["same() for B<String>", "other() for B<Int>"]);
    }
}
