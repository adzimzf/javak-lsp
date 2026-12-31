//! Smart casts of a parameter declared `Any` or `Any?`: an `is` check or a
//! `when` entry narrows it, and a `null ->` entry before the branch leaves
//! it non-null. The message names the narrowed type alone.

use super::*;

impl Snapshot {
    /// `value.name(…)` where `value` is a parameter of type `Any` or `Any?`
    /// that an `is` check or a `when` entry narrows to `receiver`: the
    /// narrowed type is the receiver, and the message names it alone
    /// (`Iterable<*>`), not the declared `Any?`. A parameter is `val`, so the
    /// narrowing holds in the whole branch. Kotlin spec, "Smart casts".
    /// Another declared type is not judged: its smart cast may be an
    /// intersection the message would name differently.
    pub(super) fn on_smart_cast_of_any(
        &self,
        declaration: &Found<'_>,
        at: &Syn,
        receiver: &Type,
        file: &FileView,
    ) -> Option<CallProblem> {
        if !features(file.language).has_smart_casts()
            || declaration.file.uri != file.uri
            || declaration.node.kind != "formal_parameter"
        {
            return None;
        }
        let declared = self.type_of_declaration(declaration)?;
        if declared.name != "Any"
            || declared.qualifier.is_some()
            || declared.dimensions > 0
            || declared.wildcard.is_some()
        {
            return None;
        }
        // `is` narrows to the receiver. A `null ->` entry before the branch
        // leaves `Any?` narrowed to `Any`.
        let by_check = !receiver.nullable
            && receiver.also.is_none()
            && smart_cast(self, at, file).is_some();
        let by_null = receiver.nullable && after_null_entry(file, at, &at.text);
        if !by_check && !by_null {
            return None;
        }
        let narrowed = Type {
            nullable: false,
            ..receiver.clone()
        };
        let written = self.written_for_message(&narrowed, file, at.start, &[])?;
        Some(CallProblem::UnresolvedOn { receiver: written })
    }
}

/// Whether `at` is in a `when (name)` entry after an entry `null ->`: there
/// the value of `name` is not null (Kotlin spec, "Smart casts").
fn after_null_entry(file: &FileView, at: &Syn, name: &str) -> bool {
    let path = path_to(&file.tree, at.start);
    let Some(index) = path.iter().rposition(|node| node.kind == "when_entry") else {
        return false;
    };
    let entry = path[index];
    let Some(when) = index.checked_sub(1).and_then(|above| path.get(above)) else {
        return false;
    };
    if when.kind != "when_expression"
        || when
            .first("when_subject")
            .and_then(|subject| subject.children.iter().find(|child| child.kind == "identifier"))
            .is_none_or(|subject| subject.text != name)
    {
        return false;
    }
    when.all("when_entry").any(|earlier| {
        earlier.end <= entry.start
            && earlier
                .child("condition")
                .is_some_and(|condition| condition.text == "null")
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{KOTLIN, reported};

    const ANY: (&str, &str) = (
        "kotlin/Any.kt",
        "package kotlin\n\npublic open class Any {\n    public open fun toString(): String = \"\"\n    public open fun hashCode(): Int = 0\n}\n",
    );
    const ITERABLE: (&str, &str) = (
        "kotlin/collections/Iterable.kt",
        "package kotlin.collections\n\npublic interface Iterable<out T>\n",
    );

    #[test]
    fn a_missing_member_on_a_parameter_narrowed_by_an_is_check_is_reported() {
        let text = "package demo\n\nfun d(value: Any) {\n    if (value is String) value.lengthMissing()\n}\n\nfun e(value: Any?) {\n    if (value is String) value.lengthMissing()\n}\n\nfun f(value: Any?) {\n    when (value) {\n        is String -> value.lengthMissing()\n        else -> {}\n    }\n}\n";
        assert_eq!(
            reported(&[KOTLIN, ANY], text),
            vec![
                ("lengthMissing".to_owned(), 3, 31),
                ("lengthMissing".to_owned(), 7, 31),
                ("lengthMissing".to_owned(), 12, 27),
            ]
        );
    }

    #[test]
    fn a_missing_member_after_a_null_entry_of_a_when_on_a_nullable_parameter_is_reported() {
        let text = "package demo\n\nfun a(value: Any?): Any =\n    when (value) {\n        null -> \"null\"\n        is Iterable<*> -> value.toStringMissing()\n        else -> value.toStringMissing()\n    }\n";
        assert_eq!(
            reported(&[KOTLIN, ANY, ITERABLE], text),
            vec![
                ("toStringMissing".to_owned(), 5, 32),
                ("toStringMissing".to_owned(), 6, 22),
            ]
        );
    }

    #[test]
    fn a_member_that_exists_and_an_unnarrowed_nullable_parameter_are_not_reported() {
        let text = "package demo\n\nclass Box {\n    fun size(): Int = 0\n}\n\nfun a(value: Any?) {\n    if (value is Box) value.size()\n    value.toStringMissing()\n}\n\nfun b(value: Any?): Any =\n    when (value) {\n        is Box -> value.size()\n        else -> value.toStringMissing()\n    }\n";
        assert!(reported(&[KOTLIN, ANY], text).is_empty(), "{:?}", reported(&[KOTLIN, ANY], text));
    }
}
