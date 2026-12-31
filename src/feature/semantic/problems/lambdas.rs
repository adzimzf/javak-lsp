//! Lambda parameters and `it` that the compiler cannot infer.

use super::*;

/// Every `it` the lambda reads, outside the lambdas inside it.
/// The parameters written without a type in the lambdas passed straight to
/// `call` (its trailing lambda or a lambda among its arguments). A lambda
/// nested deeper belongs to a call of its own, and a destructured parameter
/// `(a, b)` is not judged.
pub(super) fn untyped_lambda_parameters(call: &Syn) -> Vec<ReportedCall> {
    let passed = call.all("annotated_lambda").chain(call.child("arguments"));
    let mut found = Vec::new();
    for holder in passed {
        for lambda in holder
            .children
            .iter()
            .filter(|child| child.kind == "lambda_literal")
        {
            let Some(parameters) = lambda.first("lambda_parameters") else {
                continue;
            };
            for parameter in parameters.all("variable_declaration") {
                let [name] = parameter.children.as_slice() else {
                    continue;
                };
                if name.kind == "identifier" {
                    found.push(ReportedCall {
                        at: name.start,
                        end: name.end,
                        name: name.text.clone(),
                        problem: CallProblem::CannotInferParameter,
                    });
                    found.extend(members_read_on(lambda, &name.text));
                }
            }
        }
    }
    found
}

/// The property reads `name.member` in `lambda` of the parameter `name`,
/// which has no type: the compiler cannot find `member`. A lambda inside
/// that names `name` again hides it and is skipped.
pub(super) fn members_read_on(lambda: &Syn, name: &str) -> Vec<ReportedCall> {
    let mut found = Vec::new();
    let mut pending: Vec<&Syn> = lambda.children.iter().collect();
    while let Some(node) = pending.pop() {
        if node.kind == "lambda_literal"
            && node.first("lambda_parameters").is_some_and(|parameters| {
                parameters
                    .walk()
                    .iter()
                    .any(|n| n.kind == "identifier" && n.text == name)
            })
        {
            continue;
        }
        if node.kind == "field_access"
            && node
                .child("object")
                .is_some_and(|object| object.kind == "identifier" && object.text == name)
            && let Some(field) = node.child("field")
        {
            found.push(ReportedCall {
                at: field.start,
                end: field.end,
                name: field.text.clone(),
                problem: CallProblem::Unresolved,
            });
        }
        pending.extend(node.children.iter());
    }
    found.sort_by_key(|reported| reported.at);
    found
}

/// Whether `object` is a call, or a property read, on the result of a call
/// whose name is at one of `unresolved`: a chain `a.missing { … }.all { … }`.
pub(in crate::feature::semantic) fn on_unresolved_result(object: &Syn, unresolved: &[Position]) -> bool {
    let mut current = object;
    loop {
        match current.kind.as_str() {
            "method_invocation" => {
                if current
                    .child("name")
                    .is_some_and(|name| unresolved.contains(&name.start))
                {
                    return true;
                }
            }
            "field_access" => {}
            _ => return false,
        }
        match current.child("object") {
            Some(inner) => current = inner,
            None => return false,
        }
    }
}

/// The implicit `it` of the lambdas written after `call`, in a lambda that
/// names no parameter.
pub(super) fn implicit_uses_in_lambdas(call: &Syn) -> Vec<ReportedCall> {
    let mut found = Vec::new();
    for lambda in call.all("annotated_lambda") {
        // Only the lambda written after the call: a lambda inside it has an
        // `it` of its own.
        let written = lambda.walk().into_iter().find(|node| node.kind == "lambda_literal");
        if let Some(node) = written.filter(|node| node.first("lambda_parameters").is_none()) {
            found.extend(implicit_parameter_uses(node));
        }
    }
    found
}

pub(super) fn implicit_parameter_uses(lambda: &Syn) -> Vec<ReportedCall> {
    let mut found = Vec::new();
    let mut pending: Vec<&Syn> = lambda.children.iter().collect();
    while let Some(node) = pending.pop() {
        // A lambda that names no parameter has an `it` of its own; one that
        // names parameters leaves `it` to the lambda around it.
        if node.kind == "lambda_literal" && node.first("lambda_parameters").is_none() {
            continue;
        }
        if node.kind == "identifier" && node.text == "it" {
            found.push(ReportedCall {
                at: node.start,
                end: node.end,
                name: "it".to_owned(),
                problem: CallProblem::UnresolvedIt,
            });
        }
        pending.extend(node.children.iter());
    }
    found.sort_by_key(|reported| reported.at);
    found
}
