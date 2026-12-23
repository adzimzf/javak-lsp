//! Type parameters of a function and the way the Kotlin compiler words them
//! in a message.

use crate::parser::Syn;

/// A node's text without its whitespace, the way the compiler words a type
/// in a message (`Builder<Either<L,R>>` is `Builder<Either<L, R>>`); `None`
/// for a nullable, function or annotated type, or a projection, which are
/// not judged.
pub(super) fn squeezed_type(node: &Syn) -> Option<String> {
    let text: String = node.text.split_whitespace().collect::<Vec<_>>().join("");
    (!text.contains(['?', '(', '@', '*'])).then(|| text.replace(',', ", "))
}

/// A function's name with its receiver type, as the Kotlin compiler names
/// the function a type parameter is of (`Builder<T>.containsSequence`).
pub(super) fn function_with_receiver(function: &Syn) -> Option<String> {
    let name = function.child("name")?.text.clone();
    Some(match function.child("receiver") {
        Some(on) => format!("{}.{name}", squeezed_type(on)?),
        None => name,
    })
}

/// `squeezed_type` of a type that is not qualified.
pub(super) fn squeezed(node: &Syn) -> Option<String> {
    squeezed_type(node).filter(|text| !text.contains('.'))
}

/// Each type parameter of `function` with its bound, as written. Only where
/// every one is a plain name with at most one bound written in `<…>`.
pub(super) fn type_parameters_of(function: &Syn) -> Option<Vec<(String, Option<String>)>> {
    let mut parameters = Vec::new();
    for parameter in function.child("type_parameters")?.all("type_parameter") {
        if parameter
            .children
            .iter()
            .any(|child| !matches!(child.kind.as_str(), "type_identifier" | ":" | "type_bound"))
            || parameter.all("type_bound").count() > 1
        {
            return None;
        }
        let name = parameter.first("type_identifier")?.text.clone();
        let bound = match parameter.first("type_bound") {
            Some(bound) => Some(squeezed(bound)?),
            None => None,
        };
        parameters.push((name, bound));
    }
    Some(parameters)
}
