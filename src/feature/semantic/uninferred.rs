//! Type parameters the Kotlin compiler cannot infer because a call before
//! them is unresolved: the call has no type, so what is built on it has none
//! either. It reports `T` at each call whose type parameter nothing else
//! fixes.

use super::problems::Words;
use super::*;

/// Calls whose lambda `T` is the lambda's result and that return `T`
/// built on it, and the scope functions that return their receiver.
const SCOPE_ON_RECEIVER: &[&str] = &["also", "apply"];

impl Snapshot {
    /// The calls above `unresolved` (a call on a receiver of no type) that
    /// cannot infer a type parameter: calls chained on it that take their
    /// type parameter from the receiver, and the generic call whose lambda
    /// ends with the chain, and what is chained on that.
    pub(super) fn uninferred_after(
        &self,
        unresolved: &Syn,
        file: &FileView,
        words: &Words<'_>,
    ) -> Vec<ReportedCall> {
        let mut reported = Vec::new();
        let path = path_to(&file.tree, unresolved.start);
        let Some(mut index) = path.iter().rposition(|node| std::ptr::eq(*node, unresolved)) else {
            return reported;
        };
        // Whether the type is a call's own `T` that nothing fixed (soft),
        // or the one of the unresolved call (hard).
        let mut soft = false;
        while let Some(above) = index.checked_sub(1) {
            let current = path[index];
            let parent = path[above];
            if parent.kind == "method_invocation"
                && parent
                    .child("object")
                    .is_some_and(|object| std::ptr::eq(object, current))
            {
                let Some(name) = parent.child("name") else {
                    break;
                };
                if soft {
                    let Some(lambda) = parent
                        .all("annotated_lambda")
                        .next()
                        .and_then(|held| {
                            held.children
                                .iter()
                                .find(|child| child.kind == "lambda_literal")
                        })
                    else {
                        break;
                    };
                    if !SCOPE_ON_RECEIVER.contains(&name.text.as_str())
                        || !words.takes(&name.text, file).is_empty()
                    {
                        break;
                    }
                    reported.push(self.uninferred(name, "T"));
                    reported.push(self.uninferred(lambda, "T"));
                } else {
                    if parent.first("annotated_lambda").is_some() {
                        break;
                    }
                    let Some(parameter) = self.extension_type_parameter(&name.text, file) else {
                        break;
                    };
                    reported.push(self.uninferred(name, &parameter));
                }
                index = above;
                continue;
            }
            // The chain ends a lambda passed to a generic call.
            let (Some(held), Some(call)) = (
                above.checked_sub(1).map(|at| path[at]),
                above.checked_sub(2).map(|at| path[at]),
            ) else {
                break;
            };
            let ends_lambda = parent.kind == "lambda_literal"
                && parent
                    .children
                    .iter()
                    .rev()
                    .find(|child| child.kind != "}")
                    .is_some_and(|last| std::ptr::eq(last, current));
            if !ends_lambda
                || held.kind != "annotated_lambda"
                || call.kind != "method_invocation"
                || call.child("object").is_some()
            {
                break;
            }
            let Some(name) = call.child("name") else {
                break;
            };
            let Some(parameter) = self.generic_result_parameter(&name.text, file, words) else {
                break;
            };
            reported.push(self.uninferred(name, &parameter));
            reported.push(self.uninferred(parent, &parameter));
            soft = true;
            index = above - 2;
        }
        reported
    }

    fn uninferred(&self, at: &Syn, parameter: &str) -> ReportedCall {
        ReportedCall {
            at: at.start,
            end: at.end,
            name: at.text.clone(),
            problem: CallProblem::CannotInferType {
                parameter: parameter.to_owned(),
            },
        }
    }

    /// The type parameter every extension called `name` takes from its
    /// receiver (`T` of `Iterable<Deferred<T>>.awaitAll()`), `None` where
    /// the declarations disagree or one is not such an extension.
    fn extension_type_parameter(&self, name: &str, file: &FileView) -> Option<String> {
        let mut declarations: Vec<(&FileView, &Syn)> = self
            .functions_named(name, file, Some(&[]))
            .into_iter()
            .map(|found| (found.file, found.node))
            .collect();
        if let Some(libraries) = &self.libraries {
            let packages = self.packages_seen(file, Some(name));
            for candidate in libraries.declaring_function(name) {
                if !packages.contains(&candidate.package) {
                    continue;
                }
                let library = self.library_file(&candidate)?;
                declarations.extend(
                    top_level_functions(library)
                        .filter(|function| {
                            function
                                .child("name")
                                .is_some_and(|named| named.text == name)
                        })
                        .map(|function| (library, function)),
                );
            }
        }
        let mut wanted: Option<String> = None;
        for (_, function) in &declarations {
            let receiver = function.child("receiver")?;
            let parameter = function
                .child("type_parameters")?
                .first("type_parameter")?
                .first("type_identifier")?
                .text
                .clone();
            let written = type_of_node(receiver);
            if !mentions(&written, std::slice::from_ref(&parameter)) {
                return None;
            }
            if wanted.get_or_insert_with(|| parameter.clone()) != &parameter {
                return None;
            }
        }
        wanted
    }

    /// The type parameter of the one function `name` whose lambda
    /// parameter returns it (`T` of `fun <T> async(block: () -> T)`).
    fn generic_result_parameter(
        &self,
        name: &str,
        file: &FileView,
        words: &Words<'_>,
    ) -> Option<String> {
        if words.in_libraries(name) {
            return None;
        }
        let functions = self.functions_named(name, file, None);
        let [found] = functions.as_slice() else {
            return None;
        };
        let parameters = super::type_parameters::type_parameters_of(found.node)?;
        let [(parameter, _)] = parameters.as_slice() else {
            return None;
        };
        let takes = found.node.child("parameters")?;
        let last = takes
            .children
            .iter()
            .rfind(|child| child.kind == "formal_parameter")?;
        let text: String = last.text.split_whitespace().collect();
        text.ends_with(&format!("->{parameter}"))
            .then(|| parameter.clone())
    }
}
