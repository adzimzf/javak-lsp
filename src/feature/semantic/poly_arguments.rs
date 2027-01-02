//! The text of a call argument that is a poly expression, as a message
//! writes it: `Arrays.asList(array)` of `missing(Arrays.asList(array))`, or
//! `new ArrayList<>()`. A poly expression has no type without a target type,
//! and an undefined method gives none (JLS 15.12.2.1), so ecj re-prints the
//! argument from its syntax tree: normal spacing, ", " between arguments, and
//! no parentheses around a call. A generic call with explicit type arguments
//! is standalone, so it is written as its type (`List<String>`). Used by
//! [`super::typecheck`].

use super::typecheck::type_variables;
use super::*;

impl Snapshot {
    /// Whether an argument is a poly expression: a call with no explicit
    /// type arguments whose method is generic and returns a type that names
    /// one of its own type parameters (JLS 15.12), or a diamond `new` with no
    /// class body (JLS 15.9).
    pub(super) fn is_poly_argument(&self, argument: &Syn, file: &FileView) -> bool {
        match argument.kind.as_str() {
            "method_invocation" => self.is_poly_call(argument, file),
            "object_creation_expression" => is_diamond_creation(argument),
            _ => false,
        }
    }

    /// The text of a poly argument, re-printed. `None` where the text is not
    /// re-printed here (an anonymous class body, a nested parenthesized
    /// expression, a `this` receiver), so the report is dropped.
    pub(super) fn reprinted(&self, node: &Syn) -> Option<String> {
        let kind = node.kind.as_str();
        if kind == "identifier" || kind.ends_with("_literal") || matches!(kind, "true" | "false") {
            return Some(node.text.clone());
        }
        match kind {
            "field_access" => Some(format!(
                "{}.{}",
                self.reprinted(node.child("object")?)?,
                node.child("field")?.text
            )),
            "method_invocation" => {
                if has_kind(node, "type_arguments") {
                    return None;
                }
                let call = format!(
                    "{}({})",
                    node.child("name")?.text,
                    self.reprinted_arguments(node.child("arguments")?)?
                );
                match node.child("object") {
                    Some(object) => Some(format!("{}.{call}", self.reprinted(object)?)),
                    None => Some(call),
                }
            }
            "object_creation_expression" => {
                if !is_diamond_creation(node) {
                    return None;
                }
                let base: String = node.child("type")?.children.first()?.text.split_whitespace().collect();
                Some(format!(
                    "new {base}<>({})",
                    self.reprinted_arguments(node.child("arguments")?)?
                ))
            }
            _ => None,
        }
    }

    /// The type of a call with explicit type arguments, each method type
    /// variable replaced by the type argument given: `List<String>` for
    /// `Collections.<String>emptyList()`. `None` when the counts differ or the
    /// type is not rendered here; the caller then takes its usual path.
    pub(super) fn explicit_call_type(&self, call: &Syn, file: &FileView) -> Option<String> {
        let given: Vec<&Syn> = call
            .children
            .iter()
            .find(|child| child.kind == "type_arguments")?
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | ",") && !child.kind.ends_with("comment"))
            .collect();
        let method = self.invoked(call, file)?;
        let names = type_variables(method.node);
        if names.len() != given.len() || method.node.child("dimensions").is_some() {
            return None;
        }
        let written = method.node.child("type")?;
        self.substituted(written, method.file, &names, &given, file)
    }

    /// Whether a call is a poly expression (JLS 15.12).
    fn is_poly_call(&self, call: &Syn, file: &FileView) -> bool {
        if has_kind(call, "type_arguments") {
            return false;
        }
        let Some(method) = self.invoked(call, file) else {
            return false;
        };
        let names = type_variables(method.node);
        !names.is_empty()
            && method
                .node
                .child("type")
                .is_some_and(|written| mentions(written, &names))
    }

    /// A written type with the named type variables replaced by the given
    /// type arguments, written as the message writes types.
    fn substituted(
        &self,
        written: &Syn,
        written_in: &FileView,
        names: &[String],
        given: &[&Syn],
        file: &FileView,
    ) -> Option<String> {
        match written.kind.as_str() {
            "type_identifier" => match names.iter().position(|name| *name == written.text) {
                Some(index) => self.rendered(given[index], file, true),
                None => self.rendered(written, written_in, false),
            },
            "generic_type" => {
                let base = written.children.first()?;
                let arguments = written
                    .child("type_arguments")
                    .or_else(|| written.children.get(1))?;
                let shown = arguments
                    .children
                    .iter()
                    .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | ","))
                    .map(|argument| self.substituted(argument, written_in, names, given, file))
                    .collect::<Option<Vec<String>>>()?;
                Some(format!(
                    "{}<{}>",
                    self.rendered(base, written_in, false)?,
                    shown.join(",")
                ))
            }
            _ => self.rendered(written, written_in, false),
        }
    }

    /// The re-printed arguments of a call, joined with ", ".
    fn reprinted_arguments(&self, arguments: &Syn) -> Option<String> {
        let printed = arguments
            .children
            .iter()
            .filter(|child| {
                !matches!(child.kind.as_str(), "(" | ")" | ",") && !child.kind.ends_with("comment")
            })
            .map(|argument| self.reprinted(argument))
            .collect::<Option<Vec<String>>>()?;
        Some(printed.join(", "))
    }
}

/// A class instance creation with the diamond form `<>` and no class body.
fn is_diamond_creation(creation: &Syn) -> bool {
    !has_kind(creation, "class_body")
        && creation.child("type").is_some_and(|written| {
            written.kind == "generic_type"
                && written.children.iter().any(|child| {
                    child.kind == "type_arguments"
                        && child
                            .children
                            .iter()
                            .all(|part| matches!(part.kind.as_str(), "<" | ">"))
                })
        })
}

fn has_kind(node: &Syn, kind: &str) -> bool {
    node.children.iter().any(|child| child.kind == kind)
}

/// Whether a written type names one of the given type variables.
fn mentions(written: &Syn, names: &[String]) -> bool {
    (written.kind == "type_identifier" && names.contains(&written.text))
        || written.children.iter().any(|child| mentions(child, names))
}

#[cfg(test)]
mod tests {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;

    const JDK: [(&str, &str); 6] = [
        (
            "file:///work/java/lang/Object.java",
            "package java.lang;\npublic class Object {}\n",
        ),
        (
            "file:///work/java/lang/String.java",
            "package java.lang;\npublic final class String {}\n",
        ),
        (
            "file:///work/java/util/List.java",
            "package java.util;\npublic interface List<E> {}\n",
        ),
        (
            "file:///work/java/util/Arrays.java",
            "package java.util;\npublic class Arrays {\n  public static <T> List<T> asList(T... a) { return null; }\n}\n",
        ),
        (
            "file:///work/java/util/Collections.java",
            "package java.util;\npublic class Collections {\n  public static <T> List<T> emptyList() { return null; }\n}\n",
        ),
        (
            "file:///work/java/util/ArrayList.java",
            "package java.util;\npublic class ArrayList<E> {}\n",
        ),
    ];

    /// The messages of `com/demo/Main.java` with the given class body.
    fn messages(body: &str) -> Vec<String> {
        let indexer = Indexer::new();
        for (uri, text) in JDK {
            indexer.open(Url::parse(uri).unwrap(), text.to_owned(), Language::Java);
        }
        let uri = Url::parse("file:///work/com/demo/Main.java").unwrap();
        let source = format!("package com.demo;\nimport java.util.*;\n\nclass Main {{\n{body}\n}}\n");
        indexer.open(uri.clone(), source, Language::Java);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        snapshot
            .type_reports(file)
            .into_iter()
            .map(|report| report.finding.message)
            .collect()
    }

    #[test]
    fn a_poly_generic_call_argument_is_written_as_source() {
        assert_eq!(
            messages("  void run(String[] array) {\n    missing(Arrays.asList(array));\n  }"),
            ["The method missing(Arrays.asList(array)) is undefined for the type Main"]
        );
    }

    #[test]
    fn a_diamond_creation_argument_is_written_as_source() {
        assert_eq!(
            messages("  void run() {\n    missing(new ArrayList<>());\n  }"),
            ["The method missing(new ArrayList<>()) is undefined for the type Main"]
        );
    }

    #[test]
    fn a_generic_call_with_explicit_type_arguments_is_written_as_its_type() {
        assert_eq!(
            messages("  void run() {\n    missing(Collections.<String>emptyList());\n  }"),
            ["The method missing(List<String>) is undefined for the type Main"]
        );
    }

    #[test]
    fn a_parenthesized_poly_call_argument_drops_the_parentheses() {
        assert_eq!(
            messages("  void run() {\n    missing((Collections.emptyList()));\n  }"),
            ["The method missing(Collections.emptyList()) is undefined for the type Main"]
        );
    }

    #[test]
    fn a_poly_argument_spacing_and_line_breaks_are_normalized() {
        assert_eq!(
            messages(
                "  void run(String[] array) {\n    missing(  Arrays.asList(  array  ,\n        array )  );\n  }"
            ),
            ["The method missing(Arrays.asList(array, array)) is undefined for the type Main"]
        );
    }
}
