//! A nested type written the way the Kotlin LSP writes it: with the types
//! it is nested in (`Outer.Inner`, not `Inner`), even where it is imported.

use std::cell::OnceCell;

use crate::feature::semantic::{FileView, Found, Snapshot, Type, type_parameter_names};
use crate::language::Language;

use super::java_hover::{collapsed, method_header_in, is_type_declaration, outer_names, outer_of};

/// `written`, a type as the file `from` names it, and its type arguments,
/// each nested type named through its outer types. `parameters` are the
/// type parameters in scope.
pub(super) fn qualify(snapshot: &Snapshot, from: &FileView, parameters: &[String], written: &mut Type) {
    qualify_one(snapshot, from, parameters, written, false);
}

/// [`qualify`] for a `written` type that is, or is not, a type `argument`.
/// The type of a value itself may come from another file, so `from` needs no
/// import for it.
fn qualify_one(snapshot: &Snapshot, from: &FileView, parameters: &[String], written: &mut Type, argument: bool) {
    for inner in &mut written.arguments {
        qualify_one(snapshot, from, parameters, inner, true);
    }
    // A type from a Java signature is rewritten as a platform type later.
    // A smart cast (`written.also`) writes its own outer types.
    if written.platform
        || written.also.is_some()
        || !written.name.starts_with(char::is_uppercase)
        || written.name.contains(['.', ' ', '<', '('])
        || parameters.contains(&written.name)
    {
        return;
    }
    // `Assertion.Builder` names its class itself: another `Builder` that the
    // file sees is not it.
    let qualified = written.qualifier.as_ref().map(|qualifier| format!("{qualifier}.{}", written.name));
    let outers = if argument && qualified.is_none() {
        outers_in_scope(snapshot, &written.name, from)
    } else {
        snapshot
            .type_named(qualified.as_deref().unwrap_or(&written.name), from)
            .filter(|class| is_type_declaration(&class.node.kind))
            .map(|class| outer_names(&class))
            .unwrap_or_default()
    };
    if outers.is_empty() {
        return;
    }
    let outers = outers.join(".");
    // An import writes the outer types in the qualifier: the name has them
    // now, so only the package stays.
    if let Some(package) = written
        .qualifier
        .as_deref()
        .and_then(|qualifier| qualifier.strip_suffix(&outers))
        .filter(|package| package.is_empty() || package.ends_with('.'))
    {
        written.qualifier = package.strip_suffix('.').map(str::to_owned);
    }
    written.name = format!("{outers}.{}", written.name);
}

/// The names of the types that the type `name` of the file `from` is nested
/// in. A Kotlin file sees a nested type by its own name only where it
/// declares or imports it.
fn outers_in_scope(snapshot: &Snapshot, name: &str, from: &FileView) -> Vec<String> {
    // Most names (`String`) are not nested: find that out before the search
    // for the type, which reads every file and library for a new name.
    if from.language == Language::Kotlin && !snapshot.may_see_nested_type(name, from) {
        return Vec::new();
    }
    snapshot
        .type_named(name, from)
        .filter(|class| is_type_declaration(&class.node.kind))
        .filter(|class| {
            from.language != Language::Kotlin || snapshot.nested_type_is_in_scope(name, class, from)
        })
        .map(|class| outer_names(&class))
        .unwrap_or_default()
}

/// `text`, a type or a header written in the file of `declaration`,
/// with each simple name of a nested type written after its outer types.
/// A name that has a dot before or after it is already qualified. A type
/// parameter keeps its name.
pub(super) fn with_outer_types(snapshot: &Snapshot, declaration: &Found, text: &str) -> String {
    let parameters = OnceCell::new();
    let is_parameter = |token: &str| {
        let parameters = parameters.get_or_init(|| {
            let mut names = type_parameter_names(declaration.node);
            let mut outer = outer_of(declaration);
            while let Some(owner) = outer {
                names.extend(type_parameter_names(owner.node));
                outer = outer_of(&owner);
            }
            names
        });
        parameters.iter().any(|name| name == token)
    };
    let mut written = String::with_capacity(text.len() + 16);
    let mut rest = text;
    while let Some(start) = rest.find(|c: char| c.is_alphabetic() || c == '_') {
        written.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail
            .find(|c: char| !(c.is_alphanumeric() || c == '_'))
            .unwrap_or(tail.len());
        let token = &tail[..end];
        // `Inner.() -> Unit` names a receiver, not an outer type.
        let after = &tail[end..];
        let qualified = rest[..start].ends_with('.')
            || after.starts_with('.') && !after.starts_with(".(");
        let mut outers = if !qualified && token.starts_with(char::is_uppercase) {
            outers_in_scope(snapshot, token, declaration.file)
        } else {
            Vec::new()
        };
        if !outers.is_empty() && is_parameter(token) {
            outers.clear();
        }
        for outer in outers {
            written.push_str(&outer);
            written.push('.');
        }
        written.push_str(token);
        rest = &tail[end..];
    }
    written.push_str(rest);
    written
}

/// The Java header of the method `found`, as a Kotlin completion lists it,
/// with its nested types written after their outer types.
pub(super) fn method_header(snapshot: &Snapshot, found: &Found) -> Option<String> {
    method_header_in(
        found.node,
        &|text| with_outer_types(snapshot, found, &collapsed(text)),
        false,
        false,
    )
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    #[test]
    fn an_extension_of_a_type_two_classes_deep_names_its_outer_types() {
        let api = "package api\n\nclass Outer {\n    class Middle {\n        class Inner\n    }\n}\n";
        let main = "import api.Outer.Middle.Inner\n\nfun Inner.reset() {}\n\nfun go(inner: Inner, block: Inner.() -> Unit) {\n    inner.\n}\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(Url::parse("file:///work/api/Api.kt").unwrap(), api.to_owned(), Language::Kotlin);
        indexer.open(uri.clone(), main.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let at = Position { line: 5, column: 10 };
        let items = crate::feature::kotlin::completion::member_items(&snapshot, file, at).unwrap();
        for (label, detail) in [("reset", "() for Outer.Middle.Inner in "), ("block", "() for Outer.Middle.Inner")] {
            assert!(
                items.iter().any(|item| item.label == label && item.detail == detail),
                "{label}: {:?}",
                items.iter().map(|item| (&item.label, &item.detail)).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn a_nested_type_is_written_after_its_outer_types() {
        let api = "package api\n\nclass Outer {\n    class Inner\n}\n";
        let main = "import api.Outer.Inner\n\nclass Report {\n    fun take(a: Inner, b: Inner.() -> Unit): Inner = a\n}\n\nfun go(report: Report) {\n    report.\n}\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(Url::parse("file:///work/api/Api.kt").unwrap(), api.to_owned(), Language::Kotlin);
        indexer.open(uri.clone(), main.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let at = Position { line: 7, column: 11 };
        let items = crate::feature::kotlin::completion::member_items(&snapshot, file, at).unwrap();
        let take: Vec<_> = items
            .iter()
            .filter(|item| item.label == "take")
            .map(|item| (item.detail.as_str(), item.description.as_str()))
            .collect();
        assert!(
            take.contains(&("(a: Outer.Inner, b: Outer.Inner.() -> Unit)", "Outer.Inner")),
            "{take:?}"
        );
    }

    #[test]
    fn a_nested_type_that_a_wildcard_import_brings_is_written_after_its_outer_type() {
        let api = "package api\n\nclass Outer {\n    class Inner\n}\n";
        let main = "import api.Outer.*\n\nclass Report {\n    fun take(a: Inner): String = \"\"\n}\n\nfun go(report: Report) {\n    report.\n}\n";
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(Url::parse("file:///work/api/Api.kt").unwrap(), api.to_owned(), Language::Kotlin);
        indexer.open(uri.clone(), main.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let at = Position { line: 7, column: 11 };
        let items = crate::feature::kotlin::completion::member_items(&snapshot, file, at).unwrap();
        let take: Vec<_> = items
            .iter()
            .filter(|item| item.label == "take")
            .map(|item| item.detail.as_str())
            .collect();
        assert!(take.contains(&"(a: Outer.Inner)"), "{take:?}");
    }
}
