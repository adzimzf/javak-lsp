//! A read of an enum entry that the enum does not declare (`Genre.POETRY`).
//! Only an enum of the workspace written in the language of the file, with no
//! companion object: then nothing but the enum's own declarations can answer
//! the name, so a report is never a false one.

use super::*;

impl Snapshot {
    /// Each `Enum.name` of `file` where `Enum` declares no `name`.
    pub fn unknown_enum_entries(&self, file: &FileView) -> Vec<ReportedCall> {
        let mut reported = Vec::new();
        let mut judged: HashMap<&str, bool> = HashMap::new();
        for access in file.tree.walk() {
            if access.kind != "field_access" {
                continue;
            }
            let (Some(object), Some(name)) = (access.child("object"), access.child("field")) else {
                continue;
            };
            // A type starts with a capital: a value's members are not looked at.
            if object.kind != "identifier"
                || !object.text.starts_with(char::is_uppercase)
                // What the compiler gives every enum.
                || name.text == "entries"
            {
                continue;
            }
            // Each name is looked up as a type once: most are not enums.
            let judged = *judged.entry(&object.text).or_insert_with(|| {
                self.type_named(&object.text, file)
                    .is_some_and(|found| is_judged_enum(&found, &object.text, file))
            });
            if !judged {
                continue;
            }
            // Only here can a local or a property hide the enum's name.
            let Some(found) = self.name_in_scope(&object.text, file, object.start) else {
                continue;
            };
            if !is_judged_enum(&found, &object.text, file)
                // A name the enum writes anywhere may be one it declares.
                || found
                    .node
                    .walk()
                    .iter()
                    .any(|node| node.text == name.text && node.kind.ends_with("identifier"))
            {
                continue;
            }
            reported.push(ReportedCall {
                at: name.start,
                end: name.end,
                name: name.text.clone(),
                problem: CallProblem::Unresolved,
            });
        }
        reported
    }

    /// `Genre.values()` of a Kotlin enum that declares no `values` itself:
    /// the compiler adds it, and it gives an `Array<Genre>`.
    pub(super) fn enum_values_type(&self, call: &Syn, file: &FileView) -> Option<Type> {
        let object = call.child("object").filter(|object| object.kind == "identifier")?;
        if call.child("name")?.text != "values"
            || !features(file.language).has_enum_values_array()
            || call.child("arguments").is_some_and(|at| {
                at.children.iter().any(|child| !matches!(child.kind.as_str(), "(" | ")"))
            })
            || self
                .name_in_scope(&object.text, file, object.start)
                .is_some_and(|found| !is_type_declaration(found.node))
        {
            return None;
        }
        let owner = self
            .type_named(&object.text, file)
            .filter(|found| found.node.kind == "enum_declaration" && found.file.language == file.language)?;
        Some(Type {
            name: "Array".to_owned(),
            arguments: vec![Type::named(&owner.name.text)],
            ..Type::default()
        })
    }
}

/// Whether `found` is the enum `name`, one of the workspace written in the
/// language of `file` with no companion object.
fn is_judged_enum(found: &Found<'_>, name: &str, file: &FileView) -> bool {
    found.node.kind == "enum_declaration"
        && !found.file.library
        && found.file.language == file.language
        && found.name.text == name
        && !found
            .node
            .walk()
            .iter()
            .any(|node| node.kind == "companion_object")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::Indexer;
    use crate::language::Language;

    fn reported(text: &str) -> Vec<String> {
        let indexer = Indexer::new();
        let uri = Url::parse("file:///demo/Main.kt").unwrap();
        indexer.open(uri.clone(), text.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        snapshot
            .unknown_enum_entries(file)
            .into_iter()
            .map(|read| read.name)
            .collect()
    }

    #[test]
    fn an_entry_the_enum_lacks_is_reported() {
        let text = "package demo\n\nenum class Genre { FICTION }\n\nfun run() {\n    val genre = Genre.POETRY\n}\n";
        assert_eq!(reported(text), vec!["POETRY"]);
    }

    #[test]
    fn what_the_enum_declares_is_not_reported() {
        let text = "package demo\n\nenum class Genre {\n    FICTION;\n\n    class Nested\n}\n\nfun run() {\n    val a = Genre.FICTION\n    val b = Genre.entries\n    val c = Genre.Nested\n}\n";
        assert!(reported(text).is_empty());
    }

    #[test]
    fn an_enum_with_a_companion_object_is_not_judged() {
        let text = "package demo\n\nenum class Genre {\n    FICTION;\n\n    companion object\n}\n\nfun run() {\n    val a = Genre.POETRY\n}\n";
        assert!(reported(text).is_empty());
    }

    #[test]
    fn a_value_named_like_an_enum_is_not_judged() {
        let text = "package demo\n\nenum class Genre { FICTION }\n\nclass Shelf(val label: String)\n\nfun run(Genre: Shelf) {\n    val a = Genre.label\n}\n";
        assert!(reported(text).is_empty());
    }
}
