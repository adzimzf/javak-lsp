//! Type parameters the Kotlin compiler cannot infer because a call before
//! them is unresolved: the call has no type, so what is built on it has none
//! either. It reports `T` at each call whose type parameter nothing else
//! fixes.

use super::problems::{on_unresolved_result, Words};
use super::*;

/// Calls whose lambda `T` is the lambda's result and that return `T`
/// built on it, and the scope functions that return their receiver.
const SCOPE_ON_RECEIVER: &[&str] = &["also", "apply"];

/// The standard library's `T.let` and `T.use`: `T` and `R` are not inferred
/// from a receiver of no type, and neither is the `T` of the lambda.
const LET_LIKE: &[&str] = &["let"];

/// The signature of `let` as the compiler names it in its messages.
const LET_SIGNATURE: &str = "fun <T, R> T.let";

impl Snapshot {
    /// A `let` or `use` whose receiver has no type because an unresolved
    /// call gives it: the call itself, a chain that ends in one, or a `val`
    /// that holds one (`val result = missing(); result.let { … }`). A type
    /// parameter that only the receiver could fix is not inferred. Reports
    /// `T` and `R` at the name and `T` at the lambda.
    pub(super) fn uninferred_on_let(
        &self,
        call: &Syn,
        file: &FileView,
        words: &Words<'_>,
        unresolved: &[Position],
    ) -> Vec<ReportedCall> {
        let (Some(name), Some(object)) = (call.child("name"), call.child("object")) else {
            return Vec::new();
        };
        if !LET_LIKE.contains(&name.text.as_str())
            || !words.takes(&name.text, file).is_empty()
            || !words.in_libraries(&name.text)
        {
            return Vec::new();
        }
        let Some(lambda) = call
            .all("annotated_lambda")
            .next()
            .and_then(|held| {
                held.children
                    .iter()
                    .find(|child| child.kind == "lambda_literal")
            })
        else {
            return Vec::new();
        };
        let unknown = match object.kind.as_str() {
            "identifier" => self.held_by_unresolved_val(object, file, unresolved),
            _ => on_unresolved_result(object, unresolved),
        };
        if !unknown {
            return Vec::new();
        }
        vec![
            self.uninferred_of(name, "T", LET_SIGNATURE),
            self.uninferred_of(name, "R", LET_SIGNATURE),
            self.uninferred_of(lambda, "T", LET_SIGNATURE),
        ]
    }

    /// Whether `identifier` is a `val` whose initializer is a call on an
    /// unresolved call, or a chain ending in one.
    fn held_by_unresolved_val(
        &self,
        identifier: &Syn,
        file: &FileView,
        unresolved: &[Position],
    ) -> bool {
        let Some(found) = self.name_in_scope(&identifier.text, file, identifier.start) else {
            return false;
        };
        let declaration = found.node;
        if declaration.kind != "local_variable_declaration"
            || !declaration.text.trim_start().starts_with("val ")
        {
            return false;
        }
        declaration
            .all("variable_declarator")
            .find(|declarator| {
                declarator
                    .child("name")
                    .is_some_and(|named| named.text == identifier.text)
            })
            .and_then(|declarator| declarator.child("value"))
            .is_some_and(|value| on_unresolved_result(value, unresolved))
    }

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

    /// `Class(held, …)`, a constructor call of a workspace class with one
    /// type parameter, where every argument that takes that parameter is a
    /// `val` that an unresolved call gives (`held`). Nothing fixes the
    /// parameter, so it is not inferred. Reports it at the class name.
    pub(super) fn uninferred_on_constructor(
        &self,
        call: &Syn,
        file: &FileView,
        unresolved: &[Position],
    ) -> Option<ReportedCall> {
        let name = call.child("name")?;
        if call.child("object").is_some() || !name.text.starts_with(char::is_uppercase) {
            return None;
        }
        let class = self.type_named(&name.text, file)?;
        if class.node.kind != "class_declaration"
            || class.file.library
            || class.file.language != file.language
        {
            return None;
        }
        let parameters = super::type_parameters::type_parameters_of(class.node)?;
        let [(parameter, _)] = parameters.as_slice() else {
            return None;
        };
        let constructors = self.constructors_of(&class, file, false);
        let [constructor] = constructors.as_slice() else {
            return None;
        };
        let written = self.parameter_types(constructor);
        let arguments = super::checks::arguments_of(call.child("arguments")?);
        if arguments.len() != written.len() {
            return None;
        }
        let mut held_any = false;
        for (argument, taken) in arguments.iter().zip(&written) {
            let takes_parameter = taken
                .split(|symbol: char| !(symbol.is_alphanumeric() || symbol == '_'))
                .any(|word| word == parameter);
            if !takes_parameter {
                continue;
            }
            let value = match argument.kind.as_str() {
                "value_argument" => argument
                    .children
                    .iter()
                    .rfind(|child| !child.kind.ends_with("comment"))?,
                _ => argument,
            };
            if value.kind != "identifier"
                || !self.held_by_unresolved_val(value, file, unresolved)
            {
                return None;
            }
            held_any = true;
        }
        held_any.then(|| {
            self.uninferred_of(name, parameter, &format!("class {}<{parameter}>", name.text))
        })
    }

    /// `Class(held, …).apply { … }` or `also`, where the constructor call
    /// has no type ([`Self::uninferred_on_constructor`]). The `T` of the
    /// scope function and of its lambda are not inferred either.
    pub(super) fn uninferred_on_constructed(
        &self,
        call: &Syn,
        file: &FileView,
        words: &Words<'_>,
        unresolved: &[Position],
    ) -> Vec<ReportedCall> {
        let (Some(name), Some(object)) = (call.child("name"), call.child("object")) else {
            return Vec::new();
        };
        if object.kind != "method_invocation"
            || !SCOPE_ON_RECEIVER.contains(&name.text.as_str())
            || !words.takes(&name.text, file).is_empty()
        {
            return Vec::new();
        }
        let Some(lambda) = call
            .all("annotated_lambda")
            .next()
            .and_then(|held| {
                held.children
                    .iter()
                    .find(|child| child.kind == "lambda_literal")
            })
        else {
            return Vec::new();
        };
        if self.uninferred_on_constructor(object, file, unresolved).is_none() {
            return Vec::new();
        }
        let signature = format!("fun <T> T.{}", name.text);
        vec![
            self.uninferred_of(name, "T", &signature),
            self.uninferred_of(lambda, "T", &signature),
        ]
    }

    fn uninferred(&self, at: &Syn, parameter: &str) -> ReportedCall {
        ReportedCall {
            at: at.start,
            end: at.end,
            name: at.text.clone(),
            problem: CallProblem::CannotInferType {
                parameter: parameter.to_owned(),
                of: None,
            },
        }
    }

    fn uninferred_of(&self, at: &Syn, parameter: &str, of: &str) -> ReportedCall {
        ReportedCall {
            at: at.start,
            end: at.end,
            name: at.text.clone(),
            problem: CallProblem::CannotInferType {
                parameter: parameter.to_owned(),
                of: Some(of.to_owned()),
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
