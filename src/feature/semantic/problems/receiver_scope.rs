//! Whether a call or a function has a receiver around it: the implicit
//! receivers of a call without one, and `context(…)` parameters.

use super::*;

/// Whether a call without a receiver has nothing around it that could be
/// its receiver: it is in no type (members of the type and of what it
/// extends, a companion), no lambda (one may have a receiver), no function
/// or property with a receiver or context parameters, and not in a script
/// (whose calls go to the script's receiver).
pub(super) fn without_implicit_receivers(call: &Syn, file: &FileView) -> bool {
    if file.uri.path().ends_with(".kts") {
        return false;
    }
    // `import kotlinx.coroutines.*` brings functions of a library whose
    // sources may not be read (`runBlocking`) without naming them.
    let star_import = file.text.lines().any(|line| {
        let line = line.trim();
        line.starts_with("import ")
            && line
                .split_whitespace()
                .nth(1)
                .is_some_and(|name| name.ends_with(".*"))
    });
    if star_import {
        return false;
    }
    path_to(&file.tree, call.start)
        .into_iter()
        .take_while(|node| !std::ptr::eq(*node, call))
        .all(|node| {
            !is_type_declaration(node)
                && !is_anonymous_class(node)
                && !matches!(node.kind.as_str(), "lambda_literal" | "companion_object")
                && node.child("receiver").is_none()
                && !(node.kind == "method_declaration" && has_context_parameters(&node.text))
        })
}

/// Whether a function written `text` has `context(…)` in front of its
/// `fun`: what it lists are receivers of its body. Where no `fun` is found
/// it is taken to have them.
pub(super) fn has_context_parameters(text: &str) -> bool {
    let keyword = text.match_indices("fun").map(|(at, _)| at).find(|at| {
        let before = text[..*at].chars().next_back();
        let after = text[at + 3..].chars().next();
        before.is_none_or(char::is_whitespace)
            && after.is_some_and(|after| after.is_whitespace() || after == '<')
    });
    keyword.is_none_or(|at| text[..at].contains("context"))
}
