//! Overloads that a lambda's return type tells apart. Kotlin 1.9, "Using
//! lambda return type to refine function applicability": the overloads
//! carry `@OverloadResolutionByLambdaReturnType`, differ only in the return
//! type of the function type the lambda is passed as, and the lambda's
//! returned types fit one of them.

use super::*;

const ANNOTATION: &str = "OverloadResolutionByLambdaReturnType";

/// Where the one lambda argument of a call is.
enum Slot {
    /// After the parentheses: `count { }`.
    Trailing,
    /// In the parentheses, at this position: `count({ })`.
    At(usize),
    /// In the parentheses, named: `count(transform = { })`.
    Named(String),
}

impl Snapshot {
    /// `found` (the overload the arguments pick), unless a same-name
    /// overload annotated `@OverloadResolutionByLambdaReturnType` fits the
    /// lambda's return type better.
    pub(super) fn by_lambda_result<'a>(
        &'a self,
        call: &'a Syn,
        found: Found<'a>,
        file: &'a FileView,
    ) -> Found<'a> {
        thread_local! {
            static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        if DEPTH.with(|depth| depth.get()) >= 8 {
            return found;
        }
        DEPTH.with(|depth| depth.set(depth.get() + 1));
        let better = self.better_by_result(call, &found, file);
        DEPTH.with(|depth| depth.set(depth.get() - 1));
        better.unwrap_or(found)
    }

    /// The overload the lambda's return type picks, or none where `found`
    /// stays: no lambda is the one argument, no same-name overload is
    /// annotated, a returned type is unknown, or none or several fit.
    fn better_by_result<'a>(
        &'a self,
        call: &'a Syn,
        found: &Found<'a>,
        file: &'a FileView,
    ) -> Option<Found<'a>> {
        let (lambda, slot) = lone_lambda(call)?;
        let name = call.child("name")?.text.as_str();
        let parameters = parameters_of(found.node);
        let target = match &slot {
            Slot::Trailing => parameters.len().checked_sub(1)?,
            Slot::At(at) => *at,
            Slot::Named(key) => parameters
                .iter()
                .position(|parameter| parameter.child("name").is_some_and(|n| n.text == *key))?,
        };
        function_result(parameters.get(target)?)?;
        let siblings = self.same_name_declarations(found, name, file);
        let annotated = has_annotation(found)
            || siblings.iter().any(|sibling| has_annotation(sibling));
        if !annotated {
            return None;
        }
        let mut labels = vec![name];
        if let Slot::Named(key) = &slot {
            labels.push(key.as_str());
        }
        let mut returned = Vec::new();
        if lambda.kind == "anonymous_function" {
            // `fun(c: Char): String { … }`: its written result, else its
            // body's values, where a plain `return` is its own.
            match declared_result(lambda) {
                Some(written) => returned.push(type_of_node(written)),
                None => {
                    let block = lambda.first("function_body")?.first("block")?;
                    if !self.lambda_values(block, &labels, true, file, &mut returned) {
                        return None;
                    }
                }
            }
        } else if !self.lambda_values(lambda, &labels, false, file, &mut returned) {
            return None;
        }
        let mut candidates: Vec<Found<'a>> = siblings
            .into_iter()
            .filter(|candidate| {
                candidate.node.kind == "method_declaration"
                    && same_shape(found.node, candidate.node, target)
            })
            .collect();
        if !candidates
            .iter()
            .any(|candidate| std::ptr::eq(candidate.node, found.node))
        {
            candidates.push(found.clone());
        }
        let mut fitting: Vec<Found<'a>> = Vec::new();
        for candidate in candidates {
            let Some(written) = parameters_of(candidate.node)
                .get(target)
                .and_then(|parameter| function_result(parameter))
            else {
                continue;
            };
            let result = type_of_node(written);
            if returned
                .iter()
                .all(|value| self.accepts(candidate.node, &result, value, file))
            {
                fitting.push(candidate);
            }
        }
        // Several fit: those without the annotation, then `found` if it is
        // one of them, else the first.
        if fitting.len() > 1 {
            let plain: Vec<Found<'a>> = fitting
                .iter()
                .filter(|candidate| !has_annotation(candidate))
                .cloned()
                .collect();
            if !plain.is_empty() {
                fitting = plain;
            }
        }
        let kept = fitting
            .iter()
            .find(|candidate| std::ptr::eq(candidate.node, found.node))
            .or_else(|| fitting.first())?;
        Some(Found {
            bindings: found.bindings.clone(),
            ..kept.clone()
        })
    }

    /// The same-name functions a call can pick between with `found`: the
    /// extensions of its receiver, the members of its class, else the
    /// top-level functions.
    fn same_name_declarations<'a>(
        &'a self,
        found: &Found<'a>,
        name: &str,
        file: &'a FileView,
    ) -> Vec<Found<'a>> {
        if let Some(receiver) = found.node.child("receiver") {
            let receiver = type_of_node(receiver).name;
            return self
                .functions_named(name, file, Some(std::slice::from_ref(&receiver)))
                .into_iter()
                .filter(|candidate| {
                    candidate
                        .node
                        .child("receiver")
                        .is_some_and(|written| type_of_node(written).name == receiver)
                })
                .collect();
        }
        let owner = path_to(&found.file.tree, found.node.start)
            .into_iter()
            .rev()
            .find(|node| is_type_declaration(node));
        let Some(owner) = owner else {
            return self.functions_named(name, file, None);
        };
        let mut members = Vec::new();
        for body in owner
            .children
            .iter()
            .filter(|child| child.kind.contains("class_body"))
        {
            for member in body.children.iter().filter(|child| child.kind == "method_declaration") {
                if let Some(named) = member.child("name").filter(|named| named.text == name) {
                    members.push(Found {
                        file: found.file,
                        node: member,
                        name: named,
                        bindings: Bindings::new(),
                    });
                }
            }
        }
        members
    }

    /// Whether a function whose result is `result` takes a lambda whose
    /// result is `returned`. `Unit` takes only `Unit`. A type parameter of
    /// the function takes what its bound takes (`Any` when it has none).
    fn accepts(&self, candidate: &Syn, result: &Type, returned: &Type, file: &FileView) -> bool {
        if returned.name == "Unit" || result.name == "Unit" {
            return returned.name == result.name;
        }
        if returned.nullable && !result.nullable {
            return false;
        }
        let wanted = simple_name(&result.name);
        let bound = match bound_of(candidate, wanted) {
            Some(bound) => bound,
            None => wanted.to_owned(),
        };
        if bound == "Any" {
            return true;
        }
        self.builtin_family(returned, file)
            .iter()
            .any(|family| family.name.text == bound)
    }

    /// The types a lambda gives back: its last value and each `return@label`
    /// that targets it (not those of a nested lambda). False where one is
    /// not known.
    fn lambda_values(
        &self,
        lambda: &Syn,
        labels: &[&str],
        plain: bool,
        file: &FileView,
        out: &mut Vec<Type>,
    ) -> bool {
        let body: Vec<&Syn> = lambda
            .children
            .iter()
            .filter(|child| {
                !matches!(
                    child.kind.as_str(),
                    "{" | "}" | "->" | "lambda_parameters" | "comment" | "line_comment" | "block_comment"
                )
            })
            .collect();
        match body.last() {
            None => out.push(Type::named("Unit")),
            Some(last) => {
                if !self.value_types(last, file, out) {
                    return false;
                }
            }
        }
        let mut returns = Vec::new();
        labeled_returns(lambda, labels, plain, &mut returns);
        for statement in returns {
            match returned_value(statement) {
                None => out.push(Type::named("Unit")),
                Some(value) => {
                    if !self.value_types(value, file, out) {
                        return false;
                    }
                }
            }
        }
        true
    }

    /// The types of the values a statement or expression gives. An `if`,
    /// `when`, `try` or `?:` gives one per branch. A `throw` and a `return`
    /// give none here; a `return` is read by [`Self::lambda_values`].
    fn value_types(&self, node: &Syn, file: &FileView, out: &mut Vec<Type>) -> bool {
        let node = match node.kind.as_str() {
            "expression_statement" => match first_expression(node) {
                Some(expression) => expression,
                None => return false,
            },
            _ => node,
        };
        match node.kind.as_str() {
            "throw_expression" | "return_statement" => true,
            "assignment" | "assignment_expression" | "property_declaration"
            | "local_variable_declaration" => {
                out.push(Type::named("Unit"));
                true
            }
            "block" => match last_statement(node) {
                None => {
                    out.push(Type::named("Unit"));
                    true
                }
                Some(last) => self.value_types(last, file, out),
            },
            "if_expression" => {
                if node.first("else").is_none() {
                    return false;
                }
                let branches: Vec<&Syn> = node
                    .children
                    .iter()
                    .filter(|child| {
                        child.field.as_deref() != Some("condition")
                            && !matches!(
                                child.kind.as_str(),
                                "if" | "(" | ")" | "else" | "comment" | "line_comment" | "block_comment"
                            )
                    })
                    .collect();
                branches.len() == 2
                    && branches
                        .iter()
                        .all(|branch| self.value_types(branch, file, out))
            }
            "when_expression" => node.all("when_entry").all(|entry| {
                let body = entry
                    .children
                    .iter()
                    .skip_while(|child| child.kind != "->")
                    .skip(1)
                    .find(|child| !child.kind.contains("comment"));
                body.is_some_and(|body| self.value_types(body, file, out))
            }),
            "try_expression" => {
                let Some(body) = node.first("block") else {
                    return false;
                };
                let mut ok = self.value_types(body, file, out);
                for catch in node.all("catch_block") {
                    ok = ok && catch.first("block").is_some_and(|block| self.value_types(block, file, out));
                }
                ok
            }
            "binary_expression" if node.child("operator").is_some_and(|op| op.text == "?:") => {
                let (Some(left), Some(right)) = (node.child("left"), node.child("right")) else {
                    return false;
                };
                let start = out.len();
                if !self.value_types(left, file, out) {
                    return false;
                }
                for value in &mut out[start..] {
                    value.nullable = false;
                }
                self.value_types(right, file, out)
            }
            _ => match self.type_of_expression(node, file) {
                Some(value) => {
                    out.push(value);
                    true
                }
                None => false,
            },
        }
    }
}

/// The written result of an anonymous function (`: String` of `fun(): String`).
fn declared_result(function: &Syn) -> Option<&Syn> {
    function
        .children
        .iter()
        .skip_while(|child| child.kind != ":")
        .skip(1)
        .find(|child| is_type_kind(&child.kind))
}

/// The one lambda or anonymous function argument of a call, with where it
/// is. None when the call has no such argument or more than one.
fn lone_lambda(call: &Syn) -> Option<(&Syn, Slot)> {
    let mut found: Vec<(&Syn, Slot)> = Vec::new();
    if let Some(lambda) = call
        .first("annotated_lambda")
        .and_then(|annotated| annotated.first("lambda_literal"))
    {
        found.push((lambda, Slot::Trailing));
    }
    if let Some(list) = call.child("arguments") {
        let arguments: Vec<&Syn> = list
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .collect();
        for (at, argument) in arguments.iter().enumerate() {
            if matches!(argument.kind.as_str(), "lambda_literal" | "anonymous_function") {
                found.push((argument, Slot::At(at)));
            } else if argument.kind == "named_argument"
                && let Some(key) = argument.child("key")
                && let Some(value) = argument
                    .child("value")
                    .filter(|value| matches!(value.kind.as_str(), "lambda_literal" | "anonymous_function"))
            {
                found.push((value, Slot::Named(key.text.clone())));
            }
        }
    }
    (found.len() == 1).then(|| found.remove(0))
}

/// The function type a parameter has, when it is one.
fn function_type_of(parameter: &Syn) -> Option<&Syn> {
    parameter
        .child("type")
        .filter(|written| written.kind == "function_type")
}

/// The result type written after the `->` of a function-typed parameter.
fn function_result(parameter: &Syn) -> Option<&Syn> {
    function_type_of(parameter)?
        .children
        .iter()
        .skip_while(|child| child.kind != "->")
        .skip(1)
        .find(|child| is_type_kind(&child.kind))
}

fn is_type_kind(kind: &str) -> bool {
    matches!(kind, "type_identifier" | "generic_type" | "scoped_type_identifier")
}

/// Whether two overloads have the same receiver and the same parameter
/// types, except that the function type of the parameter `target` may
/// have another result.
fn same_shape(first: &Syn, second: &Syn, target: usize) -> bool {
    let (left, right) = (parameters_of(first), parameters_of(second));
    if left.len() != right.len() || written_of(first.child("receiver")) != written_of(second.child("receiver")) {
        return false;
    }
    left.iter().zip(&right).enumerate().all(|(at, (x, y))| {
        if at != target {
            return written_of(x.child("type")) == written_of(y.child("type"));
        }
        match (function_type_of(x), function_type_of(y)) {
            (Some(fx), Some(fy)) => function_head(fx) == function_head(fy),
            _ => false,
        }
    })
}

/// The text of a function type before its `->`: its receiver and its
/// parameter types.
fn function_head(function: &Syn) -> String {
    function
        .children
        .iter()
        .take_while(|child| child.kind != "->")
        .map(|child| child.text.split_whitespace().collect::<String>())
        .collect()
}

/// The text of a type written, without its spaces.
fn written_of(node: Option<&Syn>) -> String {
    node.map(|node| node.text.split_whitespace().collect())
        .unwrap_or_default()
}

/// `found` carries `@OverloadResolutionByLambdaReturnType`: in its modifiers,
/// or in the annotations the grammar leaves above it as siblings. A stdlib
/// header has a KDoc and `@SinceKotlin`, `@OptIn`, `@JvmName` … above
/// `@kotlin.internal.InlineOnly`, and the annotation can be among them.
fn has_annotation(found: &Found<'_>) -> bool {
    let in_modifiers = found
        .node
        .first("modifiers")
        .is_some_and(|modifiers| modifiers.text.contains(ANNOTATION));
    if in_modifiers {
        return true;
    }
    let path = path_to(&found.file.tree, found.node.start);
    let Some(at) = path.iter().position(|node| std::ptr::eq(*node, found.node)) else {
        return false;
    };
    let Some(parent) = at.checked_sub(1).map(|up| path[up]) else {
        return false;
    };
    leading_annotations(parent, found.node)
        .iter()
        .any(|annotation| annotation.text.contains(ANNOTATION))
}

/// The name a type has without its package or outer classes.
fn simple_name(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// The bound of the type parameter `name` of a function (`Any` when it
/// has none), None when `name` is no type parameter of it.
fn bound_of(function: &Syn, name: &str) -> Option<String> {
    let parameters = function.child("type_parameters")?;
    let parameter = parameters.all("type_parameter").find(|parameter| {
        parameter
            .first("type_identifier")
            .is_some_and(|declared| declared.text == name)
    })?;
    let bound = parameter
        .children
        .iter()
        .filter(|child| is_type_kind(&child.kind) && child.text != name)
        .map(|child| simple_name(child.text.split('<').next().unwrap_or("")).to_owned())
        .next();
    Some(bound.unwrap_or_else(|| "Any".to_owned()))
}

/// The statement that gives a block its value: its last one, not a comment.
fn last_statement(block: &Syn) -> Option<&Syn> {
    block.children.iter().rev().find(|child| {
        !matches!(
            child.kind.as_str(),
            "{" | "}" | "comment" | "block_comment" | "line_comment"
        )
    })
}

/// The `return` statements that target a lambda by one of its labels, not
/// those of a lambda, object or local function nested in it.
fn labeled_returns<'a>(node: &'a Syn, labels: &[&str], plain: bool, found: &mut Vec<&'a Syn>) {
    for child in &node.children {
        match child.kind.as_str() {
            "return_statement" => {
                let wanted = match child.child("label") {
                    Some(label) => labels.contains(&label.text.as_str()),
                    None => plain,
                };
                if wanted {
                    found.push(child);
                }
            }
            "lambda_literal" | "anonymous_function" | "object_literal" | "class_body"
            | "class_declaration" | "method_declaration" => {}
            _ => labeled_returns(child, labels, plain, found),
        }
    }
}

/// The value a `return` gives, none for a bare one.
fn returned_value(statement: &Syn) -> Option<&Syn> {
    statement.children.iter().find(|child| {
        child.field.as_deref() != Some("label")
            && !matches!(child.kind.as_str(), "return@" | "return")
    })
}
