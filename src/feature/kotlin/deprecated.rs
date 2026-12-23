//! A call to a Kotlin extension function the workspace marks
//! `@Deprecated("message", ReplaceWith("code"))`:
//! `'fun <T> List<T>.old(): T?' is deprecated. message. Replace with 'code'.`
//! A read of a Kotlin property marked the same way is worded
//! `'val old: List<String>' is deprecated. message. Replace with 'code'.`
//!
//! The check judges only a function or property written in a Kotlin source
//! of the workspace, with a type written for its result, and a use outside
//! any deprecated declaration. A `@Deprecated` with no `ReplaceWith` is worded
//! another way, so it is not reported. When the check cannot be sure, it
//! reports nothing.

use crate::feature::Problem;
use crate::feature::semantic::{FileView, Snapshot};
use crate::parser::Syn;

pub(super) fn problems(snapshot: &Snapshot, file: &FileView) -> Vec<Problem> {
    let Some(file) = snapshot.file(&file.uri) else {
        return Vec::new();
    };
    let mut reported = Vec::new();
    for call in file.tree.walk() {
        if call.kind != "method_invocation" || call.child("object").is_none() {
            continue;
        }
        let (Some(name), Some(found)) = (call.child("name"), snapshot.invoked(call, file)) else {
            continue;
        };
        let declaration = found.node;
        if found.file.library
            || found.file.language != file.language
            || declaration.kind != "method_declaration"
            || declaration.child("receiver").is_none()
            || in_deprecated(file, call)
        {
            continue;
        }
        let Some(message) = message(found.file, declaration) else {
            continue;
        };
        reported.push(Problem {
            at: name.start,
            end: name.end,
            code: "DEPRECATION",
            message,
            warning: true,
            unnecessary: false,
            data: None,
        });
    }
    reported.extend(properties(snapshot, file));
    reported
}

/// A read `receiver.name` of a deprecated property.
fn properties(snapshot: &Snapshot, file: &FileView) -> Vec<Problem> {
    let mut reported = Vec::new();
    for access in file.tree.walk() {
        if access.kind != "field_access" {
            continue;
        }
        let Some(field) = access.child("field").filter(|f| f.kind == "identifier") else {
            continue;
        };
        let Some(found) = snapshot.declaration_at(&file.uri, field.start) else {
            continue;
        };
        let declaration = found.node;
        if found.file.library
            || found.file.language != file.language
            || declaration.kind != "field_declaration"
            || in_deprecated(file, access)
        {
            continue;
        }
        let Some(message) = property_message(found.file, declaration) else {
            continue;
        };
        reported.push(Problem {
            at: field.start,
            end: field.end,
            code: "DEPRECATION",
            message,
            warning: true,
            unnecessary: false,
            data: None,
        });
    }
    reported
}

/// Whether a declaration around `node` is itself deprecated.
fn in_deprecated(file: &FileView, node: &Syn) -> bool {
    file.tree.walk().into_iter().any(|outer| {
        matches!(
            outer.kind.as_str(),
            "method_declaration" | "class_declaration" | "field_declaration"
        ) && outer.start <= node.start
            && node.end <= outer.end
            && annotation(outer).is_some()
    })
}

/// The text of the `@Deprecated(…)` annotation of a declaration: the only
/// annotation among its modifiers.
fn annotation(declaration: &Syn) -> Option<&str> {
    let modifiers = declaration.first("modifiers")?.text.trim();
    let inner = modifiers.strip_prefix("@Deprecated(")?;
    // A second annotation or modifier is not judged.
    (inner.trim_end().ends_with(')') && !inner.contains('@')).then_some(modifiers)
}

/// The message and the replacement of the `@Deprecated` of a declaration.
fn wording(declaration: &Syn) -> Option<(&str, &str)> {
    let arguments = annotation(declaration)?;
    let inner = arguments
        .trim_start()
        .strip_prefix("@Deprecated(")?
        .trim_end()
        .strip_suffix(')')?;
    let (text, rest) = string_literal(inner.trim_start())?;
    let rest = rest.trim_start().strip_prefix(',')?.trim_start();
    let rest = rest
        .strip_prefix("ReplaceWith(")?
        .trim_end()
        .strip_suffix(')')?;
    let (replacement, after) = string_literal(rest.trim_start())?;
    // A second argument of `ReplaceWith` (imports) is not judged.
    if !after.trim().is_empty() {
        return None;
    }
    Some((text, replacement))
}

fn property_message(file: &FileView, declaration: &Syn) -> Option<String> {
    let (text, replacement) = wording(declaration)?;
    let keyword = declaration
        .children
        .iter()
        .find(|child| matches!(child.kind.as_str(), "val" | "var"))?;
    let name = declaration.first("variable_declarator")?.child("name")?;
    let written = declaration.child("type")?;
    // The tree can drop a `?` of the type: read it from the text.
    let kind = &keyword.kind;
    Some(format!(
        "'{kind} {}: {}' is deprecated. {text}. Replace with '{replacement}'.",
        name.text,
        one_line(&file.text_between(written.start, written.end)),
    ))
}

fn message(file: &FileView, declaration: &Syn) -> Option<String> {
    let (text, replacement) = wording(declaration)?;
    let name = &declaration.child("name")?.text;
    let receiver = &declaration.child("receiver")?.text;
    let list = declaration.child("parameters")?;
    // The type written after `:` that follows the parameters.
    let at = declaration
        .children
        .iter()
        .position(|child| std::ptr::eq(child, list))?;
    let colon = declaration.children.get(at + 1)?;
    let body = declaration.children.get(at + 3)?;
    if colon.kind != ":" || body.kind != "block" {
        return None;
    }
    // The tree can drop a `?` of the type: read it from the text.
    let returned = one_line(&file.text_between(colon.end, body.start));
    if returned.is_empty() {
        return None;
    }
    let generics = declaration
        .child("type_parameters")
        .map(|parameters| format!("{} ", one_line(&parameters.text)))
        .unwrap_or_default();
    Some(format!(
        "'fun {generics}{}.{name}{}: {returned}' is deprecated. {text}. Replace with '{replacement}'.",
        one_line(receiver),
        one_line(&list.text),
    ))
}

fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A plain `"…"` at the start of `text` and what follows it. A string with an
/// escape or a template is not judged.
fn string_literal(text: &str) -> Option<(&str, &str)> {
    let body = text.strip_prefix('"')?;
    let end = body.find('"')?;
    let inside = &body[..end];
    if inside.contains(['\\', '$']) {
        return None;
    }
    Some((inside, &body[end + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;
    use crate::parser::syntax;
    use std::sync::Arc;
    use tower_lsp::lsp_types::Url;

    fn messages(text: &str) -> Vec<String> {
        let uri = Url::parse("file:///demo/src/main/kotlin/Main.kt").expect("a url");
        let tree = syntax(Language::Kotlin).tree(text);
        let file = FileView {
            uri: uri.clone(),
            language: Language::Kotlin,
            text: Arc::new(text.to_owned()),
            tree: Arc::new(tree),
            library: false,
        };
        let snapshot = Snapshot::new(vec![file]);
        let view = snapshot.file(&uri).expect("the file");
        problems(&snapshot, view)
            .into_iter()
            .map(|problem| problem.message)
            .collect()
    }

    const OLD: &str = "@Deprecated(\"Will be removed\", ReplaceWith(\"firstOrNull()\"))\nfun <T> List<T>.firstOrNone(): T? = firstOrNull()\n";

    #[test]
    fn a_call_of_a_deprecated_extension_is_worded_with_its_replacement() {
        let text = format!("{OLD}fun use(items: List<String>): String? = items.firstOrNone()\n");
        assert_eq!(
            messages(&text),
            [
                "'fun <T> List<T>.firstOrNone(): T?' is deprecated. Will be removed. Replace with 'firstOrNull()'."
            ]
        );
    }

    #[test]
    fn a_call_inside_a_deprecated_function_is_not_reported() {
        let text = format!(
            "{OLD}@Deprecated(\"x\")\nfun use(items: List<String>): String? = items.firstOrNone()\n"
        );
        assert!(messages(&text).is_empty());
    }

    #[test]
    fn a_read_of_a_deprecated_property_is_worded_with_its_replacement() {
        let text = "interface Shape {\n    @Deprecated(\"Will be removed\", ReplaceWith(\"sides()\"))\n    val sideList: List<String>\n    fun sides(): List<String>\n}\nfun count(shape: Shape): Int = shape.sideList.size\n";
        assert_eq!(
            messages(text),
            [
                "'val sideList: List<String>' is deprecated. Will be removed. Replace with 'sides()'."
            ]
        );
    }
}
