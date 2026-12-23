//! A class that declares one property twice in its primary constructor:
//! `class Book(val title: String, val title: String)`.
//!
//! The Kotlin LSP reports both parameters as `REDECLARATION` (twice each:
//! once as the parameter, once as the property they make). Every plain use of
//! the name in the class body is then `OVERLOAD_RESOLUTION_AMBIGUITY`, and a
//! property read on it (`title.length`) is an unresolved reference.
//!
//! The check judges only a name written exactly twice, with the same
//! keyword and the same type, in a class that parsed without error. A use is
//! reported only where nothing in the class body can declare the name
//! again. When the check cannot be sure, it reports nothing.

use super::abstract_members::has_error;
use crate::feature::Problem;
use crate::feature::semantic::{FileView, Snapshot};
use crate::parser::Syn;

/// The places where a bare name is read as a value of the class.
const READS: [&str; 9] = [
    "binary_expression",
    "if_expression",
    "function_body",
    "return_statement",
    "argument_list",
    "unary_expression",
    "parenthesized_expression",
    "field_access",
    "method_invocation",
];

pub(super) fn problems(snapshot: &Snapshot, file: &FileView) -> Vec<Problem> {
    let mut reported = Vec::new();
    let Some(file) = snapshot.file(&file.uri) else {
        return reported;
    };
    for class in file.tree.walk() {
        if class.kind == "class_declaration" && !has_error(class) {
            check(class, &mut reported);
        }
    }
    reported
}

fn check(class: &Syn, reported: &mut Vec<Problem>) {
    let Some(parameters) = class.child("parameters") else {
        return;
    };
    let properties: Vec<&Syn> = parameters
        .all("formal_parameter")
        .filter(|parameter| parameter.first("val").or(parameter.first("var")).is_some())
        .collect();
    for property in &properties {
        let Some(name) = property.child("name") else {
            continue;
        };
        let twins: Vec<&&Syn> = properties
            .iter()
            .filter(|other| other.child("name").is_some_and(|other| other.text == name.text))
            .collect();
        // The message of a name written three times is not known.
        let [first, second] = twins[..] else {
            continue;
        };
        if !std::ptr::eq(*first, *property) {
            continue;
        }
        let (Some(keyword), Some(other_keyword)) = (keyword(first), keyword(second)) else {
            continue;
        };
        let (Some(type_a), Some(type_b)) = (first.child("type"), second.child("type")) else {
            continue;
        };
        if keyword != other_keyword || type_a.text != type_b.text {
            continue;
        }
        let written = format!("{}: {}", name.text, type_a.text);
        for twin in [first, second] {
            let Some(at) = twin.child("name") else {
                continue;
            };
            reported.push(redeclaration(at, format!("{written}\n{written}")));
            reported.push(redeclaration(at, format!("{keyword} {written}")));
        }
        if let Some(body) = class.child("body") {
            uses(body, &name.text, &written, keyword, reported);
        }
    }
}

fn keyword(parameter: &Syn) -> Option<&'static str> {
    if parameter.first("val").is_some() {
        Some("val")
    } else if parameter.first("var").is_some() {
        Some("var")
    } else {
        None
    }
}

fn redeclaration(at: &Syn, declarations: String) -> Problem {
    Problem {
        at: at.start,
        end: at.end,
        code: "REDECLARATION",
        message: format!("Conflicting declarations:\n{declarations}"),
        warning: false,
        unnecessary: false,
        data: None,
    }
}

/// The reads of `name` in `body`: each is ambiguous between the two
/// properties, and a property read on it is unresolved.
fn uses(body: &Syn, name: &str, written: &str, keyword: &str, reported: &mut Vec<Problem>) {
    let mut found: Vec<(&Syn, &Syn)> = Vec::new();
    for node in body.walk() {
        for child in &node.children {
            if child.kind != "identifier" || child.text != name {
                continue;
            }
            let role = child.field.as_deref();
            let member = matches!(
                (node.kind.as_str(), role),
                ("field_access", Some("field")) | ("method_invocation", Some("name"))
            );
            if member {
                continue;
            }
            // Something in the body may declare the name again: not judged.
            if role == Some("name") || !READS.contains(&node.kind.as_str()) {
                return;
            }
            found.push((node, child));
        }
    }
    for (parent, at) in found {
        let selector = (parent.kind == "field_access" && at.field.as_deref() == Some("object"))
            .then(|| parent.child("field"))
            .flatten();
        reported.push(Problem {
            at: at.start,
            end: at.end,
            code: "OVERLOAD_RESOLUTION_AMBIGUITY",
            message: format!(
                "Overload resolution ambiguity between candidates:\n{keyword} {written}\n{keyword} {written}"
            ),
            warning: false,
            unnecessary: false,
            data: None,
        });
        if let Some(selector) = selector {
            reported.push(Problem {
                at: selector.start,
                end: selector.end,
                code: "UNRESOLVED_REFERENCE",
                message: format!("Unresolved reference '{}'.", selector.text),
                warning: false,
                unnecessary: false,
                data: None,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;
    use crate::parser::syntax;
    use std::sync::Arc;
    use tower_lsp::lsp_types::Url;

    fn codes(code: &str) -> Vec<&'static str> {
        let file = FileView {
            uri: Url::parse("file:///demo/Main.kt").expect("a url"),
            language: Language::Kotlin,
            text: Arc::new(code.to_owned()),
            tree: Arc::new(syntax(Language::Kotlin).tree(code)),
            library: false,
        };
        let snapshot = Snapshot::new(vec![file.clone()]);
        problems(&snapshot, &file).into_iter().map(|p| p.code).collect()
    }

    #[test]
    fn a_property_written_twice_is_redeclared_and_its_reads_are_ambiguous() {
        let code = "class B(val title: String, val title: String) {\n    fun f() = title.length\n}\n";
        assert_eq!(
            codes(code),
            [
                "REDECLARATION",
                "REDECLARATION",
                "REDECLARATION",
                "REDECLARATION",
                "OVERLOAD_RESOLUTION_AMBIGUITY",
                "UNRESOLVED_REFERENCE"
            ]
        );
    }

    #[test]
    fn different_types_or_a_local_of_the_name_are_not_judged() {
        assert!(codes("class B(val a: String, val a: Int)\n").is_empty());
        let code = "class B(val a: String, val a: String) {\n    fun f(a: Int) = a\n}\n";
        assert_eq!(codes(code).len(), 4);
    }
}
