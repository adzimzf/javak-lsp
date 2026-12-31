//! Which members a cursor may name after a `.`: the Kotlin rules of
//! `private`, `protected` and `internal`.

use super::hover::{Declaration, modifiers_with};
use crate::feature::semantic::{FileView, Found, Snapshot};
use crate::parser::Position;

/// Whether a member is one the cursor may use: not a private one of another
/// class, and a protected one only through a receiver the rule allows.
pub(super) fn visible(
    declaration: &Declaration<'_>,
    class: &Found<'_>,
    receiver: &[Found<'_>],
    world: &Snapshot,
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
        return protected_reachable(world, receiver, class, at_file, at);
    }
    !(internal && class.file.library)
}

/// Whether a protected member of `owner` may be named through a receiver
/// whose lineage is `receiver` (the receiver's type and its supertypes).
/// A lexically enclosing class `D` of the use must be `owner` or below it,
/// and the receiver must be `D` or below it.
/// Source: spec/kotlin-protected-visibility.md (goal directory).
fn protected_reachable(
    world: &Snapshot,
    receiver: &[Found<'_>],
    owner: &Found<'_>,
    at_file: &FileView,
    at: Position,
) -> bool {
    let same = |a: &Found<'_>, b: &Found<'_>| a.file.uri == b.file.uri && a.name.start == b.name.start;
    world.enclosing_classes(at_file, at).iter().any(|inner| {
        receiver.iter().any(|value| same(value, inner))
            && world.with_supertypes(inner).iter().any(|above| same(above, owner))
    })
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::feature::kotlin::completion::member_items;
    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The labels offered at the `$0` marker of `source`.
    fn labels_at_marker(source: &str) -> Vec<String> {
        let line = source.lines().position(|line| line.contains("$0")).unwrap();
        let column = source.lines().nth(line).unwrap().find("$0").unwrap();
        let source = source.replace("$0", "");
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), source.clone(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let at = Position { line: line as u32, column: column as u32 };
        member_items(&snapshot, file, at)
            .unwrap()
            .into_iter()
            .map(|item| item.label)
            .collect()
    }

    #[test]
    fn a_protected_member_is_offered_through_a_base_typed_receiver_in_the_base_class() {
        let labels = labels_at_marker(
            "package com.demo\n\
             sealed class Strategy {\n\
                 protected open fun describe(default: String): String = default\n\
                 class Holder(private val delegate: Strategy) {\n\
                     fun run() {\n\
                         delegate.$0\n\
                     }\n\
                 }\n\
             }\n",
        );
        assert!(labels.iter().any(|label| label == "describe"), "{labels:?}");
    }

    #[test]
    fn a_protected_member_is_not_offered_through_a_base_typed_receiver_in_a_sibling() {
        let labels = labels_at_marker(
            "package com.demo\n\
             sealed class Strategy {\n\
                 protected open fun describe(default: String): String = default\n\
             }\n\
             class Other(private val delegate: Strategy) : Strategy() {\n\
                 fun run() {\n\
                     delegate.$0\n\
                 }\n\
             }\n",
        );
        assert!(!labels.iter().any(|label| label == "describe"), "{labels:?}");
    }

    #[test]
    fn a_protected_member_is_offered_through_a_receiver_of_the_subclass_type() {
        let labels = labels_at_marker(
            "package com.demo\n\
             sealed class Strategy {\n\
                 protected open fun describe(default: String): String = default\n\
             }\n\
             class Other(private val next: Other) : Strategy() {\n\
                 fun run() {\n\
                     next.$0\n\
                 }\n\
             }\n",
        );
        assert!(labels.iter().any(|label| label == "describe"), "{labels:?}");
    }
}
