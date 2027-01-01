//! The order of the items after a `.`, as the Kotlin LSP has it.

use std::cmp::Reverse;

use crate::feature::semantic::{Bindings, FileView, Snapshot, Type};
use crate::parser::{Position, Syn};

use super::hover::Declaration;
use super::inference;

/// How well what is typed matches a name: its start, the humps of its camel
/// case, or its letters spread over it.
pub(super) fn match_tier(label: &str, prefix: &str) -> Option<u8> {
    if prefix.is_empty() {
        return Some(0);
    }
    let lowered = label.to_lowercase();
    let wanted = prefix.to_lowercase();
    if lowered.starts_with(&wanted) {
        return Some(0);
    }
    let letters: Vec<char> = label.chars().collect();
    // Where what is typed is written in the name, its first place decides:
    // `i` of `filterIndexed` matches inside `filter`, not at `Indexed`.
    if let Some(at) = lowered.find(&wanted) {
        let at = lowered[..at].chars().count();
        let begins_hump = letters.get(at).is_some_and(|letter| letter.is_uppercase());
        return Some(if begins_hump { 1 } else { 2 });
    }
    let pattern: Vec<char> = wanted.chars().collect();
    humps_skipped(&letters, 0, &pattern).map(|_| 1)
}

/// [`match_tier`] for a static member of a Java class: the Kotlin LSP
/// takes the case of the first typed letter as it is. `E` finds `EMPTY_LIST`
/// but not `emptyEnumeration`, and `e` finds `emptyList` but not `EMPTY_LIST`.
pub(super) fn static_match_tier(label: &str, prefix: &str) -> Option<u8> {
    if let Some(first) = prefix.chars().next() {
        let named = label.chars().next();
        let same_letter = named.is_some_and(|letter| letter.to_lowercase().eq(first.to_lowercase()));
        let same_case = named == Some(first);
        if first.is_uppercase() && !same_case || same_letter && !same_case {
            return None;
        }
    }
    // Typed in lower case, a letter matches a capital only where a word
    // begins: not the `I` of `LIST` in `EMPTY_LIST`.
    if prefix.chars().all(|letter| !letter.is_uppercase()) {
        let mut before = ' ';
        let masked: String = label
            .chars()
            .map(|letter| {
                let inside = letter.is_uppercase() && before.is_uppercase();
                before = letter;
                if inside { '\u{0}' } else { letter }
            })
            .collect();
        return match_tier(&masked, prefix);
    }
    match_tier(label, prefix)
}

/// How what a static Java method returns (`description`, written as Kotlin
/// shows it: `(Mutable)Iterator<T!>`) fits the type the place wants: `0` it is
/// that type or a subtype of it, `1` it is a type parameter of the method
/// (`min` may give an `Int`), `2` neither.
pub(super) fn static_fit(
    world: &Snapshot,
    from: &FileView,
    at: Position,
    method: &Syn,
    description: &str,
    wanted: &Type,
) -> u8 {
    let named = description
        .rsplit(' ')
        .next()
        .unwrap_or(description)
        .trim_start_matches("(Mutable)")
        .trim_end_matches(['!', '?']);
    let base = named.split('<').next().unwrap_or(named).trim_end_matches(['!', '?']);
    if base == wanted.name {
        return 0;
    }
    let is_parameter = method.first("type_parameters").is_some_and(|parameters| {
        parameters
            .text
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| word == base)
    });
    if is_parameter {
        return 1;
    }
    let value = Type {
        name: base.to_owned(),
        arguments: Vec::new(),
        dimensions: 0,
        wildcard: None,
        qualifier: None,
        nullable: false,
        platform: false,
        also: None,
    };
    let subtype = world
        .family_at(&value, from, at)
        .iter()
        .any(|class| class.name.text == wanted.name);
    if subtype { 0 } else { 2 }
}

/// The fewest humps passed over where `pattern` is the start of a hump of
/// `label` (a capital) followed by letters that go on in it or begin a later
/// hump; `None` where it is not.
fn humps_skipped(label: &[char], from: usize, pattern: &[char]) -> Option<usize> {
    let Some((first, rest)) = pattern.split_first() else {
        return Some(0);
    };
    let mut passed = 0;
    let mut best: Option<usize> = None;
    for at in from..label.len() {
        let begins_hump = at == 0 || label[at].is_uppercase();
        if !begins_hump {
            continue;
        }
        if label[at].to_lowercase().next() == Some(*first) {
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
            let after = (0..=run)
                .rev()
                .filter_map(|taken| humps_skipped(label, at + 1 + taken, &rest[taken..]))
                .min();
            if let Some(after) = after {
                best = Some(best.map_or(passed + after, |known| known.min(passed + after)));
            }
        }
        passed += 1;
    }
    best
}

/// Whether a member of a project class is in the run of what the receiver
/// introduces. Of a class receiver only the class's own members are; through
/// a type parameter those of the bound's supertypes are too.
pub(super) fn introduced_run(declared: bool, class_index: usize, by_bound_name: bool, overrides: bool) -> bool {
    declared && (class_index == 0 || by_bound_name) && !overrides
}

/// The ordering key of an item: what the Kotlin LSP files it under. The
/// fields are compared in the order written.
#[derive(Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    /// Whether the name is not exactly what is typed: `to` comes first for
    /// `.to`, before any member.
    pub(super) inexact: bool,
    pub(super) group: u8,
    /// A method the receiver's Java class introduces comes before the ones
    /// it overrides or inherits (`setWritable()` before `File.equals()`).
    pub(super) introduced: Reverse<bool>,
    /// A Kotlin member marked `@Deprecated` comes at the end of its run,
    /// however its name matches.
    pub(super) retired: bool,
    /// A member whose type is not the one the place wants comes after
    /// those whose type is (`isEmpty()` before `iterator()` in a function
    /// returning `Boolean`).
    pub(super) unwanted: bool,
    pub(super) rank: usize,
    /// How the properties of one rank are split: those found by their
    /// getter's name only (`path` for `getPath` typed `e`) last, and before
    /// that those not of the type the place wants (`isRooted` before
    /// `extension` for a `Boolean`).
    pub(super) split: (bool, bool),
    /// Of extensions of one rank, how well the written receiver fits the
    /// value ([`looseness`]).
    pub(super) looseness: u8,
    /// An unwanted operator member matched inside its name comes after the
    /// other such members (`spliterator()` before `iterator()` for `to`).
    pub(super) unwanted_operator: bool,
    /// Of the extensions of a type parameter or `Any`, those of a nullable
    /// receiver (`T?`, `Any?`) come before the others, imported or not.
    pub(super) nullable_generic: Reverse<bool>,
    /// Of the extensions of a type parameter or `Any`: those of a project
    /// file of an imported package first (`0`), then the default-imported
    /// library ones (`1`), then not imported project ones (`2`) and not
    /// imported library ones (`3`).
    pub(super) generic_tier: u8,
    /// An extension of a package the file does not import comes after the
    /// imported ones of its receiver, the deprecated ones among them
    /// (`sumBy` before `asStream` of `kotlin.streams`).
    pub(super) unimported: bool,
    /// An extension marked `@Deprecated` comes after the others of its
    /// receiver.
    pub(super) deprecated: bool,
    /// Of one rank, an extension whose result is a subtype of the type the
    /// place wants comes first, as the nullable receiver does not split it
    /// (`isNotEmpty` and `isNullOrEmpty` for a `Boolean`).
    pub(super) unfitted: bool,
    /// Of one rank, an extension of a nullable receiver comes after
    /// those of a non-null one.
    pub(super) nullable: bool,
    pub(super) tier: u8,
    /// Of one tier, a member declared in another package than the call
    /// comes after those declared in its package.
    pub(super) away: bool,
    /// Of names that hold what is typed inside a word: one that ends with it
    /// (`count` for `t`) comes before one that goes on after it (`contains`).
    pub(super) goes_on: bool,
    /// Of names matched from their start by their humps, how many humps are
    /// passed over (`foldIndexed` before `flatMapIndexed` for `fi`).
    pub(super) skipped: usize,
    /// How an extension's result fits the type the place wants ([`fit`]).
    pub(super) fit: u8,
    /// A Java method written as the type the place wants, with no `!`
    /// (`LocalDate` where `LocalDate` is wanted), comes after the Java
    /// methods of a platform type (`plusDays` before `plus`).
    pub(super) exact_java: bool,
    /// Of one rank, the property a Java getter gives comes after a Kotlin
    /// one (`localizedMessage` after `message`).
    pub(super) from_getter: bool,
    /// The extension [`enclosing_scope_function`] names comes before the
    /// others of its rank.
    pub(super) enclosing: Reverse<bool>,
    pub(super) label: String,
    /// Of one name, the extension of the nearer receiver first.
    pub(super) distance: usize,
    /// Of overloads of one name: fewer parameters first, then every
    /// `{ … }` variant before the `( … )` ones, then the shorter.
    pub(super) arity: usize,
    pub(super) lambda: u8,
    pub(super) width: usize,
    /// Of overloads of the same width, as they are written.
    pub(super) written: String,
}

impl Key {
    /// Fills what follows from the name and what is typed.
    pub(super) fn weigh_name(&mut self, prefix: &str) {
        self.inexact = self.label != prefix;
        let letters: Vec<char> = self.label.chars().collect();
        let pattern: Vec<char> = prefix.to_lowercase().chars().collect();
        let from_start = letters.first().and_then(|letter| letter.to_lowercase().next())
            == pattern.first().copied();
        let wanted = prefix.to_lowercase();
        self.goes_on = self.label.to_lowercase().find(&wanted).is_some_and(|at| {
            at > 0 && at + wanted.len() < self.label.len()
        });
        self.skipped = match match_tier(&self.label, prefix) {
            Some(1) if from_start => humps_skipped(&letters, 0, &pattern).unwrap_or(usize::MAX),
            Some(1) => usize::MAX,
            _ => 0,
        };
    }
}

/// `let` or `run`, where the member typed is the last statement of that
/// call's lambda, so it is the call's result: the Kotlin LSP then lists the
/// extension of the same name before the other scope functions. The
/// specification gives completion no order. `path` leads to the cursor.
pub(super) fn enclosing_scope_function<'a>(path: &[&'a Syn]) -> Option<&'a str> {
    let at = path.iter().rposition(|node| node.kind == "lambda_literal")?;
    let (lambda, statement) = (path[at], *path.get(at + 1)?);
    let last = lambda.children.iter().rev().find(|child| child.kind != "}")?;
    if statement.kind != "field_access" || !std::ptr::eq(last, statement) {
        return None;
    }
    let held = path[..at].last()?;
    let call = path[..at].iter().rev().nth(1)?;
    if held.kind != "annotated_lambda" || call.kind != "method_invocation" {
        return None;
    }
    let name = call.child("name")?.text.as_str();
    matches!(name, "let" | "run").then_some(name)
}

/// Whether `at` is in a condition of a `when` without a subject. The
/// condition is a `Boolean`, but the Kotlin LSP does not order by that
/// type there, as it does in an `if` condition. `path` leads to `at`.
pub(super) fn in_subjectless_when_condition(path: &[&Syn], at: Position) -> bool {
    path.windows(2).any(|pair| {
        pair[0].kind == "when_expression"
            && pair[0].first("when_subject").is_none()
            && pair[1].kind == "when_entry"
            && pair[1].child("condition").is_some_and(|condition| condition.covers(at))
    })
}

/// The place of an extension's receiver: the value's own class, then any
/// supertype of it (all alike: `Collection` and `Iterable` for a
/// `MutableCollection`), then a type parameter or `Any` (`family_size`).
pub(super) fn receiver_rank(distance: usize, family_size: usize) -> usize {
    match distance {
        0 => 0,
        _ if distance < family_size => 1,
        _ => 2,
    }
}

/// How loosely an extension's written receiver fits the value's type, which
/// the Kotlin LSP lists after the exact ones: `0` the element type is as
/// written (or the receiver has none), `1` a star (`Sequence<*>`), `2` a
/// nullable element (`Sequence<T?>`) of a value whose element is not.
pub(super) fn looseness(written: &str, actual: &Type) -> u8 {
    let Some(open) = written.find('<') else {
        return 0;
    };
    let inner = written[open + 1..].trim_end_matches('?').trim_end_matches('>').trim();
    if inner == "*" {
        1
    } else if inner.ends_with('?') && actual.arguments.first().is_some_and(|element| !element.nullable) {
        2
    } else {
        0
    }
}

/// How what a function returns fits `wanted`: `0` it is a subtype of it,
/// `1` it is a type parameter the receiver leaves open, so it may be one,
/// `2` neither.
pub(super) fn fit(
    world: &Snapshot,
    from: &FileView,
    at: Position,
    declaration: &Declaration<'_>,
    bindings: &Bindings,
    returned: &str,
    wanted: &str,
) -> u8 {
    let open = declared_result(declaration.node).is_some_and(|result| {
        !bindings.contains_key(result.trim_end_matches('?'))
            && inference::bounds(declaration)
                .iter()
                .any(|(name, _)| name == result.trim_end_matches('?'))
    });
    if open {
        return 2;
    }
    let base = |text: &str| text.split(['<', ' ']).next().unwrap_or(text).to_owned();
    if returned.ends_with('?') && !wanted.ends_with('?') {
        return 2;
    }
    let returned = base(returned.trim_end_matches('?'));
    let wanted = base(wanted.trim_end_matches('?'));
    if returned == wanted {
        return 0;
    }
    let value = Type {
        name: returned,
        arguments: Vec::new(),
        dimensions: 0,
        wildcard: None,
        qualifier: None,
        nullable: false,
        platform: false,
        also: None,
    };
    let subtype = world
        .family_at(&value, from, at)
        .iter()
        .any(|class| class.name.text == wanted);
    if subtype { 0 } else { 2 }
}

/// The result type a function declaration writes.
fn declared_result(node: &Syn) -> Option<String> {
    node.children
        .iter()
        .skip_while(|child| child.kind != "function_value_parameters")
        .skip(1)
        .find(|child| super::hover::is_type_node(child))
        .map(super::hover::type_text)
}

/// Whether the extension with receiver `known` (`Collection<T>? in
/// kotlin.collections`) hides the one with receiver `other` of the same name
/// and parameters: not where both the receiver and the package differ
/// (`Collection<*>?.isNullOrEmpty` of a library beside the one of
/// `kotlin.collections`).
pub(super) fn hides_receiver(known: &str, other: &str) -> bool {
    let (Some(known), Some(other)) = (known.rsplit_once(" in "), other.rsplit_once(" in ")) else {
        return true;
    };
    known.0 == other.0 || known.1 == other.1
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sorted(prefix: &str, names: &[&str]) -> Vec<String> {
        let mut keys: Vec<Key> = names
            .iter()
            .map(|name| {
                let mut key = Key {
                    tier: match_tier(name, prefix).expect("the name matches"),
                    label: (*name).to_owned(),
                    ..Key::default()
                };
                key.weigh_name(prefix);
                key
            })
            .collect();
        keys.sort();
        keys.into_iter().map(|key| key.label).collect()
    }

    #[test]
    fn extensions_of_a_type_parameter_go_nullable_first_then_by_where_they_come_from() {
        let key = |label: &str, nullable_generic, generic_tier| Key {
            label: label.to_owned(),
            nullable_generic: Reverse(nullable_generic),
            generic_tier,
            ..Key::default()
        };
        let mut keys = [
            key("zProject", false, 2),
            key("applyIf", false, 3),
            key("also", false, 1),
            key("samePackage", false, 0),
            key("zNullable", true, 2),
            key("alsoIfNull", true, 3),
        ];
        keys.sort();
        let labels: Vec<_> = keys.iter().map(|key| key.label.as_str()).collect();
        assert_eq!(labels, ["zNullable", "alsoIfNull", "samePackage", "also", "zProject", "applyIf"]);
    }

    #[test]
    fn through_a_type_parameter_the_members_of_a_supertype_are_introduced_too() {
        assert!(!introduced_run(true, 1, false, false));
        assert!(introduced_run(true, 1, true, false));
        assert!(!introduced_run(true, 1, true, true));
        assert!(!introduced_run(false, 0, true, false));
    }

    #[test]
    fn a_name_that_passes_over_fewer_humps_comes_first() {
        assert_eq!(
            sorted("fi", &["forEachIndexed", "flatMapIndexed", "foldIndexed"]),
            ["foldIndexed", "flatMapIndexed", "forEachIndexed"]
        );
    }

    #[test]
    fn only_a_when_without_subject_leaves_its_condition_unordered_by_type() {
        let condition = |code: &str| {
            let tree = crate::parser::syntax(crate::language::Language::Kotlin).tree(code);
            let at = Position { line: 0, column: code.find("it.a").expect("a member") as u32 + 3 };
            in_subjectless_when_condition(&crate::feature::semantic::path_to(&tree, at), at)
        };
        assert!(condition("fun f() { when { it.a -> 1 } }"));
        assert!(!condition("fun f() { when (x) { it.a -> 1 } }"));
        assert!(!condition("fun f() { when { x -> it.a } }"));
        assert!(!condition("fun f() { if (it.a) 1 }"));
    }

    #[test]
    fn the_name_typed_comes_first() {
        assert_eq!(sorted("to", &["toList", "to"]), ["to", "toList"]);
    }

    #[test]
    fn a_method_the_class_introduces_comes_before_one_it_overrides() {
        let overriding = Key { label: "equals".to_owned(), ..Key::default() };
        let introduced = Key { label: "setWritable".to_owned(), introduced: Reverse(true), rank: 2, ..Key::default() };
        assert!(introduced < overriding);
    }

    #[test]
    fn a_member_of_the_package_of_the_call_comes_before_another_and_a_deprecated_one_last() {
        let member = |label: &str, rank, away, retired| Key { label: label.to_owned(), rank, away, retired, ..Key::default() };
        let mut keys = [member("aaa", 0, false, true), member("and", 0, true, false), member("assert", 0, false, false), member("zeta", 2, false, false)];
        keys.sort();
        assert_eq!(keys.map(|key| key.label), ["assert", "and", "zeta", "aaa"]);
    }

    #[test]
    fn every_supertype_ranks_alike() {
        assert_eq!(receiver_rank(0, 5), 0);
        assert_eq!(receiver_rank(1, 5), receiver_rank(3, 5));
        assert_eq!(receiver_rank(5, 5), 2);
    }
}
