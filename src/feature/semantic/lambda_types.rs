//! The types that a Kotlin lambda gets from the function type it is passed as: its parameters, `it`, its receiver and its wanted result.

use super::*;

impl Snapshot {
    /// The type of `x` in `{ x -> … }`: the one written for it, else the
    /// one the function type the lambda is passed as gives it.
    pub(super) fn kotlin_lambda_parameter_type(&self, declaration: &Found<'_>) -> Option<Type> {
        let path = path_to(&declaration.file.tree, declaration.node.start);
        let lambda = path
            .iter()
            .rev()
            .find(|node| node.kind == "lambda_literal")?;
        let parameters = lambda.first("lambda_parameters")?;
        if let Some(component) = self.destructured_component_type(lambda, declaration) {
            return component;
        }
        let at = parameters
            .children
            .iter()
            .filter(|child| child.kind == "variable_declaration")
            .position(|child| child.start == declaration.node.start)?;
        if let Some(written) = declaration.node.children.iter().find(|child| {
            matches!(
                child.kind.as_str(),
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            )
        }) {
            return Some(type_of_node(written));
        }
        let Some(types) = self
            .lambda_signature(lambda, declaration.file)
            .or_else(|| self.sam_constructor_parameters(lambda, declaration.file))
        else {
            // `writer` in `StringWriter().use { writer -> … }`: a function
            // of the standard library that no source declares.
            return (at == 0)
                .then(|| self.stdlib_lambda_parameter(lambda, declaration.file))
                .flatten();
        };
        types.into_iter().nth(at)
    }

    /// `it` in a Kotlin lambda written without parameters: the one
    /// parameter of the function type it is passed as.
    pub(super) fn implicit_lambda_parameter(
        &self,
        expression: &Syn,
        from: &FileView,
    ) -> Option<Type> {
        let path = path_to(&from.tree, expression.start);
        let lambda = path.iter().rev().find(|node| {
            node.kind == "lambda_literal" && node.first("lambda_parameters").is_none()
        })?;
        let Some(mut types) = self.lambda_signature(lambda, from) else {
            return self.stdlib_lambda_parameter(lambda, from);
        };
        (types.len() == 1).then(|| types.remove(0))
    }

    /// The parameter types of the function type a Kotlin lambda is passed
    /// as, read from the call it is an argument of: `(Circle) -> Unit` of
    /// `fun each(action: (Circle) -> Unit)`.
    pub(super) fn lambda_signature(&self, lambda: &Syn, from: &FileView) -> Option<Vec<Type>> {
        // `T.() -> R` has a receiver and no `it`: it has no parameter. In
        // `T.(U) -> R` the receiver is `this` and the parameter is `U`.
        let (receiver, parameters) = self.lambda_function(lambda, from)?;
        (receiver.is_none() || !parameters.is_empty()).then_some(parameters)
    }

    /// The receiver and the parameter types of the function type a Kotlin
    /// lambda is passed as: `Builder` and none for `Builder.() -> Unit`.
    pub(super) fn lambda_function(
        &self,
        lambda: &Syn,
        from: &FileView,
    ) -> Option<(Option<Type>, Vec<Type>)> {
        self.lambda_function_type(lambda, from, false)
            .map(|(receiver, parameters, _)| (receiver, parameters))
    }

    /// The type a Kotlin lambda must give back, written after the `->` of
    /// the function type it is passed as: `Boolean` of `(T) -> Boolean`.
    /// None where it is a type variable of the callee that nothing binds.
    pub(super) fn lambda_wanted_result(&self, lambda: &Syn, from: &FileView) -> Option<Type> {
        self.lambda_function_type(lambda, from, true)?.2
    }

    /// `by_result` picks the callee as a call's result does (its overload
    /// by the lambda's return type); otherwise by its arguments alone, which
    /// keeps the lambda's own result from being needed again.
    fn lambda_function_type(
        &self,
        lambda: &Syn,
        from: &FileView,
        by_result: bool,
    ) -> Option<(Option<Type>, Vec<Type>, Option<Type>)> {
        let path = path_to(&from.tree, lambda.start);
        let index = path.iter().rposition(|node| std::ptr::eq(*node, lambda))?;
        let parent = *path.get(index.checked_sub(1)?)?;
        let call = *path.get(index.checked_sub(2)?)?;
        let position = match parent.kind.as_str() {
            "annotated_lambda" => None,
            "argument_list" => parent
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                .position(|child| child.start == lambda.start),
            _ => return None,
        };
        if call.kind != "method_invocation"
            || (parent.kind == "argument_list" && position.is_none())
        {
            return None;
        }
        let callee = if by_result {
            self.invoked(call, from)?
        } else {
            self.picked(call, from)?
        };
        // `check<Any?> { … }`: the type arguments written stand for the
        // function's type parameters.
        let mut bindings = callee.bindings.clone();
        // `with(node) { … }`: the arguments bind `T` of `T.() -> R`.
        if let Some(bound) = self.bound_by_arguments(&callee, call, from) {
            for (name, bound) in bound {
                bindings.entry(name).or_insert(bound);
            }
        }
        if let Some(written) = call.first("type_arguments") {
            for (name, projection) in type_parameter_names(callee.node)
                .into_iter()
                .zip(written.all("type_projection"))
            {
                if let Some(inner) = projection.children.first() {
                    bindings.insert(name, type_of_node(inner));
                }
            }
        }
        // Kotlin spec, local type inference: when the callee's result is
        // one of its own type parameters and nothing else binds it, the
        // expected type of the call binds it (`val p: P = mockk { … }`
        // gives `T = P`, so the lambda receiver is `P`). Not used for
        // `by_result`, which decides the overload by the lambda's result.
        if !by_result
            && let Some(returned) = callee.node.child("type").map(type_of_node)
            && type_parameter_names(callee.node).contains(&returned.name)
            && !bindings.contains_key(&returned.name)
            && let Some(wanted) = inference_guard::guarded_at(from, call.start, || {
                self.expected_type_of(call, from)
            })
        {
            unify(&returned, &wanted, &type_parameter_names(callee.node), &mut bindings);
        }
        let parameters = parameters_of(callee.node);
        let parameter = match position {
            Some(at) => parameters.get(at)?,
            None => parameters.last()?,
        };
        let function = parameter
            .child("type")
            .filter(|written| written.kind == "function_type")?;
        let types = function.first("function_type_parameters")?;
        let is_type = |child: &&Syn| {
            matches!(
                child.kind.as_str(),
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            )
        };
        // The type written before the `.` of `Builder.() -> Unit`.
        let receiver = function
            .children
            .iter()
            .take_while(|child| child.kind != "function_type_parameters")
            .find(is_type)
            .map(|written| substituted(self.anchored_in_callee(&callee, type_of_node(written)), &bindings));
        let parameters = types
            .children
            .iter()
            .filter(is_type)
            .map(|child| substituted(self.anchored_in_callee(&callee, type_of_node(child)), &bindings))
            .collect();
        let result = function
            .children
            .iter()
            .skip_while(|child| child.kind != "function_type_parameters")
            .skip(1)
            .filter(is_type)
            .last()
            .map(type_of_node)
            .filter(|result| {
                bindings.contains_key(&result.name)
                    || !type_parameter_names(callee.node).contains(&result.name)
            })
            .map(|result| substituted(self.anchored_in_callee(&callee, result), &bindings));
        Some((receiver, parameters, result))
    }

    /// The type `this` is without a label where `at` is in a Kotlin file:
    /// the receiver of the nearest lambda written `Builder.() -> Unit`, or
    /// of the extension function around it.
    pub(super) fn implicit_receiver(&self, file: &FileView, at: Position) -> Option<Type> {
        for ancestor in path_to(&file.tree, at).into_iter().rev() {
            match ancestor.kind.as_str() {
                "lambda_literal" => {
                    if let Some(receiver) = self
                        .lambda_function(ancestor, file)
                        .and_then(|(receiver, _)| receiver)
                    {
                        return Some(receiver);
                    }
                }
                "method_declaration" => {
                    return ancestor.child("receiver").map(type_of_node);
                }
                // `val List<T>.types get() = …`: the getter's `this`.
                "field_declaration" if ancestor.child("receiver").is_some() => {
                    return ancestor.child("receiver").map(type_of_node);
                }
                _ => {}
            }
        }
        None
    }

    /// The type of `this`, or of `this@label`, in Kotlin. Kotlin spec,
    /// `this` expressions: `this` is the receiver of the innermost scope
    /// that has one (a lambda `T.() -> R`, an extension function or
    /// property, a classifier). A label picks the closest scope it names,
    /// and an explicit lambda label replaces the function name of the lambda.
    pub(super) fn type_of_this(&self, expression: &Syn, from: &FileView) -> Option<Type> {
        let label = expression.text.split_once('@').map(|(_, label)| label.trim());
        let path = path_to(&from.tree, expression.start);
        for (index, ancestor) in path.iter().enumerate().rev() {
            let wanted = |name: Option<&str>| label.is_none_or(|label| name == Some(label));
            match ancestor.kind.as_str() {
                "lambda_literal" => {
                    if wanted(lambda_name(&path, index))
                        && let Some((Some(receiver), _)) = self.lambda_function(ancestor, from)
                    {
                        return Some(receiver);
                    }
                }
                "method_declaration" | "field_declaration" => {
                    if wanted(declared_name(ancestor))
                        && let Some(receiver) = ancestor.child("receiver")
                    {
                        return Some(type_of_node(receiver));
                    }
                }
                _ if is_type_declaration(ancestor) => {
                    if wanted(ancestor.child("name").map(|name| name.text.as_str()))
                        && let Some(name) = ancestor.child("name")
                    {
                        // JLS 15.8.3, Kotlin spec "this expressions": in a
                        // generic class its own parameters are its arguments.
                        return Some(Type {
                            arguments: type_parameter_names(ancestor)
                                .iter()
                                .map(|name| Type::named(name))
                                .collect(),
                            ..Type::named(&name.text)
                        });
                    }
                }
                _ => {}
            }
        }
        match label {
            Some(_) => None,
            None => Some(Type::named(&enclosing_type(&from.tree, expression.start)?.0)),
        }
    }

    /// `it` of a Kotlin lambda passed to a standard library function no
    /// source declares: the element of the collection it is called on
    /// (`filter` of a `List<T>`), or the value itself (`let`, `also`).
    pub(super) fn stdlib_lambda_parameter(&self, lambda: &Syn, from: &FileView) -> Option<Type> {
        let path = path_to(&from.tree, lambda.start);
        let index = path.iter().rposition(|node| std::ptr::eq(*node, lambda))?;
        let call = *path.get(index.checked_sub(2)?)?;
        if call.kind != "method_invocation" || path.get(index - 1)?.kind != "annotated_lambda" {
            return None;
        }
        let name = call.child("name")?;
        let receiver = match call.child("object") {
            Some(object) => self.type_of_expression(object, from)?,
            None => self.implicit_receiver(from, call.start)?,
        };
        match name.text.as_str() {
            "let" | "also" | "takeIf" | "takeUnless" | "use" => Some(receiver),
            "filter" | "filterNot" | "map" | "mapNotNull" | "flatMap" | "forEach" | "onEach"
            | "any" | "all" | "none" | "count" | "first" | "firstOrNull" | "last"
            | "lastOrNull" | "find" | "findLast" | "takeWhile" | "dropWhile" | "partition"
            | "groupBy" | "associateBy" | "associateWith" | "sortedBy" | "sortedByDescending"
            | "maxBy" | "minBy" | "maxByOrNull" | "minByOrNull" | "sumOf" | "distinctBy"
            | "indexOfFirst" | "indexOfLast"
                if receiver.dimensions == 0
                    && matches!(
                        receiver.name.as_str(),
                        "List"
                            | "MutableList"
                            | "Set"
                            | "MutableSet"
                            | "Collection"
                            | "MutableCollection"
                            | "Iterable"
                            | "MutableIterable"
                            | "Sequence"
                    ) =>
            {
                receiver.arguments.into_iter().next()
            }
            _ => None,
        }
    }
}

/// The name a Kotlin lambda is called by in `this@name`: its own label
/// (`name@ { }`), else the name of the function it is an argument of.
fn lambda_name<'a>(path: &[&'a Syn], index: usize) -> Option<&'a str> {
    let parent = *path.get(index.checked_sub(1)?)?;
    if let Some(label) = parent.first("label") {
        return Some(label.text.trim_end_matches('@'));
    }
    let call = *path.get(index.checked_sub(2)?)?;
    call.child("name").map(|name| name.text.as_str())
}

/// The name a method or a property is declared with.
fn declared_name(node: &Syn) -> Option<&str> {
    node.child("name")
        .or_else(|| node.first("variable_declarator")?.child("name"))
        .map(|name| name.text.as_str())
}
