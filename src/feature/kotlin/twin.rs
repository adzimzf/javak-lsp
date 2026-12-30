//! Which declaration the Kotlin LSP documents a library extension from. The
//! standard library writes most collection extensions once for each receiver.
//! Where the function parameter of one names its own parameters
//! (`transform: (index: Int, T) -> R`), the Kotlin LSP shows the KDoc of the
//! `Array<out T>` declaration for `Iterable`, `Collection` and `List` too
//! ("in the original array"). Without such names (`(T) -> R`) it shows the
//! receiver's own.
//!
//! Also `ifEmpty` of a collection.
//!
//! Not covered: the Kotlin LSP also takes the `Array` KDoc for some
//! extensions with no such name (`intersect`, `union`, `maxWith`).

use super::hover::Snippet;
use crate::feature::semantic::{Found, Snapshot, package_of, type_of_node};
use crate::parser::{Position, Syn};

/// The `Array` declaration whose KDoc stands for that of `found`.
pub(super) fn documented<'a>(snapshot: &'a Snapshot, found: &Found<'a>) -> Option<Found<'a>> {
    if !found.file.library || found.node.kind != "method_declaration" {
        return None;
    }
    let receiver = found.node.child("receiver").map(type_of_node)?;
    // `ifEmpty` of a collection is written for a receiver `C` that
    // `where C : Collection<*>` bounds; the Kotlin LSP shows the KDoc of the
    // `Array` one ("Returns this array if it's not empty").
    let lines: Vec<&str> = found.file.text.lines().collect();
    let if_empty = found.name.text == "ifEmpty"
        && lines
            .iter()
            .skip(found.name.start.line as usize)
            .take(3)
            .any(|line| line.contains("C : Collection<*>"));
    // `String.filterIndexed(predicate: (index: Int, Char) -> Boolean)` shows
    // the KDoc of the `CharSequence` one ("a char sequence").
    let twin_receiver = twin_receiver(&receiver.name);
    if !if_empty && twin_receiver.is_empty() {
        return None;
    }
    let (types, parameters) = signature(&lines, found.node, found.name.start)?;
    if !if_empty && !names_lambda_parameters(&parameters) {
        return None;
    }
    let package = package_of(snapshot, found.file)?;
    let name = &found.name.text;
    snapshot
        .library_extension_files(if if_empty { "*" } else { twin_receiver }, name, &package)
        .into_iter()
        .find_map(|file| {
            let lines: Vec<&str> = file.text.lines().collect();
            file.tree.children.iter().find_map(|node| {
                let declared = node.child("name").filter(|declared| declared.text == *name)?;
                if node.kind != "method_declaration" {
                    return None;
                }
                let of_array = if if_empty {
                    lines
                        .iter()
                        .skip(declared.start.line as usize)
                        .take(3)
                        .any(|line| line.contains("C : Array<*>"))
                } else {
                    type_of_node(node.child("receiver")?).name == twin_receiver
                };
                if !of_array {
                    return None;
                }
                let twin = Found {
                    file,
                    node,
                    name: declared,
                    bindings: found.bindings.clone(),
                };
                let (their_types, their_parameters) = signature(&lines, node, declared.start)?;
                (their_types == types && shape(&their_parameters) == shape(&parameters))
                    .then_some(twin)
            })
        })
}

/// The receiver of the declaration whose KDoc stands for that of a declaration
/// with the receiver `name`; empty if there is none.
fn twin_receiver(name: &str) -> &'static str {
    match name {
        "Iterable" | "Collection" | "List" => "Array",
        "String" => "CharSequence",
        _ => "",
    }
}

/// The type parameters and the value parameters of a declaration, as written.
fn signature(lines: &[&str], node: &Syn, name: Position) -> Option<(String, String)> {
    let snippet = Snippet::of(lines, node)?;
    let declaration = snippet.declaration(name)?;
    let written = |kind: &str| {
        declaration
            .node
            .first(kind)
            .map(|node| node.text.clone())
            .unwrap_or_default()
    };
    Some((written("type_parameters"), written("function_value_parameters")))
}

/// `parameters` with the type of every parameter that is not a function
/// dropped: the Kotlin LSP takes the first `Array` declaration whose type
/// parameters, parameter names and function types agree, whatever the other
/// parameters' types are. `Iterable<T>.zip(other: Iterable<R>, transform)`
/// shows the KDoc of `Array<out T>.zip(other: Array<out R>, transform)` ("this
/// array and the [other] array"), the first of the two `Array` ones, not of
/// the one with `other: Iterable<R>`.
fn shape(parameters: &str) -> String {
    let mut parts = Vec::new();
    let (mut depth, mut start) = (0i32, 0);
    let inner = parameters.trim().trim_start_matches('(').trim_end_matches(')');
    for (at, character) in inner.char_indices() {
        match character {
            '(' | '<' | '[' => depth += 1,
            ')' | '>' | ']' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&inner[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&inner[start..]);
    parts
        .iter()
        .map(|part| match part.split_once(':') {
            Some((name, _)) if !part.contains("->") => name.trim().to_string(),
            _ => part.trim().to_string(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

/// Whether a function type among `parameters` names a parameter of its own:
/// a second `:` in one parameter, after the one before its type.
fn names_lambda_parameters(parameters: &str) -> bool {
    parameters.match_indices("->").any(|(arrow, _)| {
        let before = &parameters[..arrow];
        let Some(close) = before.rfind(')') else {
            return false;
        };
        let mut depth = 0;
        for (at, character) in before[..=close].char_indices().rev() {
            match character {
                ')' => depth += 1,
                '(' => depth -= 1,
                _ => {}
            }
            if depth == 0 {
                return before[at..close].contains(':');
            }
        }
        false
    })
}

#[cfg(test)]
mod tests {
    use super::{names_lambda_parameters, shape, twin_receiver};

    #[test]
    fn a_string_takes_the_kdoc_of_a_char_sequence() {
        assert_eq!(twin_receiver("String"), "CharSequence");
        assert_eq!(twin_receiver("List"), "Array");
        assert_eq!(twin_receiver("Map"), "");
    }

    #[test]
    fn only_function_types_count_in_a_shape() {
        assert_eq!(
            shape("(other: Iterable<R>, transform: (a: T, b: R) -> V)"),
            shape("(other: Array<out R>, transform: (a: T, b: R) -> V)")
        );
        assert_ne!(
            shape("(transform: (index: Int, T) -> Iterable<R>)"),
            shape("(transform: (index: Int, T) -> Sequence<R>)")
        );
    }

    #[test]
    fn a_named_lambda_parameter_is_told_from_a_parameter() {
        assert!(names_lambda_parameters("(transform: (index: Int, T) -> R)"));
        assert!(names_lambda_parameters("(initial: R, operation: (acc: R, T) -> R)"));
        assert!(!names_lambda_parameters("(destination: C, transform: (T) -> R)"));
        assert!(!names_lambda_parameters("(index: Int, defaultValue: (Int) -> T)"));
        assert!(!names_lambda_parameters("(other: Iterable<T>)"));
    }
}
