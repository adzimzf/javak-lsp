//! The annotations of a Kotlin file that name no type: `@Unknown class Box`.
//! The Kotlin compiler says `Unresolved reference 'Unknown'.` at the name.
//! An annotation is reported only where every place its type could come from
//! is read and none has it, so a gap in what is read is a missing report,
//! never a false one.

use super::problems::reads_kotlin_stdlib;
use super::*;

/// Annotations the Kotlin compiler knows without a library: the standard
/// library's sources may be partial, and these must not look unknown.
const BUILT_IN: &[&str] = &[
    "Deprecated",
    "DeprecatedSinceKotlin",
    "Suppress",
    "SinceKotlin",
    "ExtensionFunctionType",
    "ParameterName",
    "UnsafeVariance",
    "DslMarker",
    "PublishedApi",
    "Target",
    "Retention",
    "Repeatable",
    "MustBeDocumented",
    "Throws",
    "Volatile",
    "Transient",
    "Strictfp",
    "Synchronized",
    "JvmStatic",
    "JvmField",
    "JvmOverloads",
    "JvmName",
    "JvmInline",
    "JvmRecord",
    "JvmDefault",
    "JvmSynthetic",
    "JvmSuppressWildcards",
    "JvmWildcard",
    "JvmMultifileClass",
    "JvmPackageName",
    "JvmSerializableLambda",
    "OptIn",
    "RequiresOptIn",
    "ExperimentalStdlibApi",
    "OverloadResolutionByLambdaReturnType",
    "BuilderInference",
];

impl Snapshot {
    /// The annotations written on the declarations of a Kotlin file whose
    /// type is declared nowhere.
    pub fn unresolved_annotations(&self, file: &FileView) -> Vec<ReportedCall> {
        let mut candidates: Vec<&Syn> = Vec::new();
        written_names(&file.tree, &mut candidates);
        if candidates.is_empty() {
            return Vec::new();
        }
        // The same name is asked once.
        let mut answers: HashMap<&str, bool> = HashMap::new();
        candidates
            .into_iter()
            .filter(|name| {
                *answers
                    .entry(name.text.as_str())
                    .or_insert_with(|| self.names_no_type(&name.text, file))
            })
            .map(|name| ReportedCall {
                at: name.start,
                end: name.end,
                name: name.text.clone(),
                problem: CallProblem::Unresolved,
            })
            .collect()
    }

    /// Whether `name`, written as a type in `file`, is a type no source,
    /// library or import can bring.
    fn names_no_type(&self, name: &str, file: &FileView) -> bool {
        if BUILT_IN.contains(&name)
            || !reads_kotlin_stdlib(self.libraries.as_deref())
            || self.type_named(name, file).is_some()
            || self
                .libraries
                .as_ref()
                .is_some_and(|libraries| !libraries.declaring(name).is_empty())
        {
            return false;
        }
        // An import brings the name, or a package nothing here declares may.
        if imports(file).iter().any(|import| {
            if import.wildcard {
                !self.package_exists(&import.name)
            } else {
                import.visible_name() == name
            }
        }) {
            return false;
        }
        // Written by another file, or aliased here: a declaration the type
        // lookup does not list (`typealias Mark = Other`).
        let alias = format!("typealias {name}");
        !file.text.contains(&alias)
            && !self
                .every_file()
                .any(|other| other.uri != file.uri && !other.library && other.text.contains(name))
    }
}

/// The names of the annotations in the modifiers below `node`, found without
/// listing every node of the tree.
fn written_names<'a>(node: &'a Syn, found: &mut Vec<&'a Syn>) {
    for child in &node.children {
        if matches!(child.kind.as_str(), "modifiers" | "constructor_modifiers") {
            found.extend(
                child
                    .children
                    .iter()
                    .filter(|modifier| modifier.kind == "annotation")
                    .filter_map(annotation_name),
            );
        }
        written_names(child, found);
    }
}

/// The name an annotation of a declaration writes, where it is one simple
/// name (`Mark` of `@Mark`, `@field:Mark` or `@Mark(1)`), not a qualified one.
fn annotation_name(annotation: &Syn) -> Option<&Syn> {
    annotation
        .children
        .iter()
        .find_map(|child| match child.kind.as_str() {
            "type_identifier" => Some(child),
            "constructor_invocation" => child
                .children
                .first()
                .filter(|first| first.kind == "type_identifier"),
            _ => None,
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::indexer::Indexer;
    use crate::indexer::library::Libraries;
    use crate::language::Language;
    use std::io::Write;

    /// The names of the annotations a Kotlin file reports, with `sources`
    /// (path, text) read as the libraries' sources and `others` as files of
    /// the workspace.
    fn reported(sources: &[(&str, &str)], others: &[(&str, &str)], text: &str) -> Vec<String> {
        let directory = tempfile::tempdir().unwrap();
        let jar = directory.path().join("sources.zip");
        let mut writer = zip::ZipWriter::new(std::fs::File::create(&jar).unwrap());
        for (path, source) in sources {
            writer
                .start_file(*path, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(source.as_bytes()).unwrap();
        }
        writer.finish().unwrap();
        let mut indexer = Indexer::new();
        indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("out")));
        indexer.libraries.replace(&[jar]);
        for (name, other) in others {
            let uri = Url::parse(&format!("file:///demo/{name}")).unwrap();
            indexer.open(uri, (*other).to_owned(), Language::Kotlin);
        }
        let uri = Url::parse("file:///demo/Main.kt").unwrap();
        indexer.open(uri.clone(), text.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        snapshot
            .unresolved_annotations(file)
            .into_iter()
            .map(|call| format!("{}@{}:{}", call.name, call.at.line, call.at.column))
            .collect()
    }

    const STDLIB: (&str, &str) = (
        "kotlin/String.kt",
        "package kotlin\n\npublic class String\n",
    );
    const LIBRARY: (&str, &str) = (
        "org/foo/Bar.kt",
        "package org.foo\n\nannotation class Bar\nannotation class Lib\n",
    );

    #[test]
    fn an_unknown_annotation_is_reported_on_every_kind_of_declaration() {
        let text = "package demo\n\n@One class Box @Two constructor(@Three val a: String) {\n    @Four val p = 1\n    @Five fun f(@Six b: String) {}\n}\n@Seven fun g() {}\n";
        let found = reported(&[STDLIB], &[], text);
        assert_eq!(
            found,
            [
                "One@2:1",
                "Two@2:16",
                "Three@2:33",
                "Four@3:5",
                "Five@4:5",
                "Six@4:17",
                "Seven@6:1"
            ]
        );
    }

    #[test]
    fn a_known_annotation_is_not_reported() {
        let text = "package demo\n\nimport org.foo.Lib\n\nannotation class Mark\nclass Outer {\n    annotation class Inner\n    @Inner @Mark @Lib @field:Mark @get:Lib @Deprecated(\"x\") @Suppress(\"y\") @JvmStatic @org.foo.Bar @Other fun f() {}\n}\n@file:JvmName(\"Main\")\n";
        let found = reported(
            &[STDLIB, LIBRARY],
            &[("Other.kt", "package demo\nannotation class Other\n")],
            text,
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn nothing_is_judged_before_the_standard_library_is_read() {
        let found = reported(&[], &[], "package demo\n\n@Unknown class Box\n");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn a_wildcard_import_of_a_package_nothing_has_hides_the_name() {
        let text = "package demo\n\nimport org.missing.*\n\n@Unknown class Box\n";
        let found = reported(&[STDLIB], &[], text);
        assert!(found.is_empty(), "{found:?}");
    }
}
