//! The type an expression, a declaration or a lambda has, as far as the sources say.

use super::*;
use super::function_types::is_function_type;

impl Snapshot {
    /// The type an expression has, as far as the sources say.
    pub fn type_of_expression(&self, expression: &Syn, from: &FileView) -> Option<Type> {
        let at = expression.start;
        match expression.kind.as_str() {
            "identifier" => {
                if features(from.language).has_smart_casts()
                    && let Some(narrowed) = smart_cast(self, expression, from)
                {
                    return Some(narrowed);
                }
                let Some(declaration) = self.name_in_scope(&expression.text, from, at) else {
                    if features(from.language).has_implicit_lambda_parameter()
                        && expression.text == "it"
                    {
                        return self.implicit_lambda_parameter(expression, from);
                    }
                    return None;
                };
                self.type_of_declaration(&declaration)
            }
            "this" => {
                // In an extension, `this` is the receiver it extends.
                let extended = path_to(&from.tree, at)
                    .into_iter()
                    .rev()
                    .find_map(|ancestor| match ancestor.kind.as_str() {
                        "method_declaration" | "field_declaration" => {
                            ancestor.child("receiver").map(type_of_node)
                        }
                        _ if is_type_declaration(ancestor) => Some(Type::named(
                            &ancestor.child("name")?.text,
                        )),
                        _ => None,
                    });
                match extended {
                    Some(extended) => Some(extended),
                    None => Some(Type::named(&enclosing_type(&from.tree, at)?.0)),
                }
            }
            "named_argument" => self.type_of_expression(expression.child("value")?, from),
            // `String.class` is a `Class<String>`.
            "class_literal" => {
                let named = expression.children.first().map(type_of_node)?;
                Some(Type {
                    arguments: vec![named],
                    ..Type::named("Class")
                })
            }
            "field_access" => {
                let object = expression.child("object")?;
                let field = expression.child("field")?;
                if field.kind == "this" {
                    return Some(type_of_node(object));
                }
                // `Circle::class` is a `KClass<Circle>`.
                if features(from.language).has_class_reference_operator()
                    && field.text == "class"
                    && expression
                        .children
                        .iter()
                        .any(|child| child.kind == "." && child.text == "::")
                {
                    return Some(Type {
                        arguments: vec![Type::named(&object.text)],
                        qualifier: Some("kotlin.reflect".to_owned()),
                        ..Type::named("KClass")
                    });
                }
                let owner = match self.type_of_expression(object, from) {
                    Some(receiver) => self.members_holder(&receiver, from, object.start)?,
                    // `Token.TokenType.StartTag`: the object names a type.
                    None => {
                        let written: String = object.text.split_whitespace().collect();
                        let names_a_type = written.split('.').all(|part| {
                            !part.is_empty()
                                && part.chars().all(|character| {
                                    character.is_alphanumeric() || character == '_'
                                })
                        });
                        let first = written.split('.').next().unwrap_or_default();
                        if !names_a_type
                            || self
                                .name_in_scope(first, from, object.start)
                                .is_some_and(|found| !is_type_declaration(found.node))
                        {
                            return None;
                        }
                        self.type_named(&written, from)
                            .filter(|found| is_type_declaration(found.node))?
                    }
                };
                // A member type is found in the owner's body.
                let member_type = owner.node.child("body").and_then(|body| {
                    body.children.iter().find(|child| {
                        is_type_declaration(child)
                            && child
                                .child("name")
                                .is_some_and(|named| named.text == field.text)
                    })
                });
                let member = match member_type {
                    Some(declaration) => self.declared(owner.file, declaration)?,
                    None => self
                        .member(&owner, &field.text, None)
                        .filter(|member| !is_private_java_field(member, from))
                        .or_else(|| self.java_getter(&owner, &field.text, from))
                        .or_else(|| self.mapped_collection_member(&owner, &field.text, from))
                        .or_else(|| {
                            let receiver = self.type_of_expression(object, from)?;
                            let receiver = self.extension_receiver(&receiver, from, object.start);
                            self.scoped_extension(&receiver, &field.text, true, None, None, from, object.start)
                                .or_else(|| self.extension_property(&receiver, &field.text, from))
                        })?,
                };
                // `Token.TokenType`: a member type, named in full so that it
                // is not taken for another type of its simple name.
                if is_type_declaration(member.node) {
                    let qualified = self.qualified_type_name(member.file, member.node);
                    let (qualifier, name) = qualified.rsplit_once('.')?;
                    return Some(Type {
                        qualifier: Some(qualifier.to_owned()),
                        ..Type::named(name)
                    });
                }
                self.type_of_declaration(&member)
            }
            "method_invocation" => {
                let method = self.invoked(expression, from)?;
                if is_type_declaration(method.node) || is_constructor(method.node) {
                    // `Cache<Item>()` is a `Cache<Item>`: the type arguments
                    // the call writes stay.
                    let mut built = Type::named(&method.name.text);
                    if let Some(written) = expression.first("type_arguments") {
                        built.arguments = written
                            .all("type_projection")
                            .filter_map(|projection| projection.children.first())
                            .map(type_of_node)
                            .collect();
                    }
                    return Some(built);
                }
                let mut returned = self.type_of_declaration(&method)?;
                // What a Java signature returns is a platform type for
                // Kotlin, and stays one through the calls that follow.
                if features(method.file.language).declares_platform_types()
                    && !features(from.language).declares_platform_types()
                {
                    mark_platform_arguments(&mut returned);
                }
                // A type variable the arguments bind is what they bind it to,
                // even to a variable of the caller's of the same name.
                match self.inferred_from_arguments(&method, &returned, expression, from) {
                    Some(inferred) => Some(inferred),
                    None => Some(self.unbound_variable_erased(&method, returned)),
                }
            }
            "object_creation_expression" => expression.child("type").map(type_of_node),
            // `new Node[0]` is a `Node[]`.
            "array_creation_expression" => {
                let element = expression.child("type").map(type_of_node)?;
                let dimensions = expression
                    .walk()
                    .into_iter()
                    .filter(|node| node.kind == "dimensions_expr")
                    .count()
                    + expression
                        .children
                        .iter()
                        .filter(|child| child.kind == "dimensions")
                        .map(|dimensions| dimensions.text.matches('[').count())
                        .sum::<usize>();
                Some(Type {
                    dimensions: element.dimensions + dimensions,
                    ..element
                })
            }
            "cast_expression" => expression.child("type").map(type_of_node),
            // `value as Type` is a `Type`, `value as? Type` a `Type?`.
            "as_expression" => {
                let safe = expression.children.iter().any(|child| child.text == "as?");
                let written = type_of_node(expression.children.last()?);
                Some(Type { nullable: written.nullable || safe, ..written })
            }
            "parenthesized_expression" => {
                let inner = first_expression(expression)?;
                self.type_of_expression(inner, from)
            }
            "ternary_expression" => {
                let consequence = expression.child("consequence")?;
                self.type_of_expression(consequence, from)
            }
            // `if (flag) A() else B()` is what its branches are: the first
            // that tells.
            "if_expression" if features(from.language).has_smart_casts() => expression
                .children
                .iter()
                .filter(|branch| {
                    branch.field.as_deref() != Some("condition")
                        && matches!(
                            branch.kind.as_str(),
                            "block" | "method_invocation" | "identifier" | "field_access"
                        )
                })
                .filter_map(branch_value)
                .find_map(|value| self.type_of_expression(value, from)),
            "when_expression" if features(from.language).has_smart_casts() => {
                self.type_of_agreeing_branches(expression, from)
            }
            "array_access" => {
                let array = expression.child("array")?;
                let mut element = self.type_of_expression(array, from)?;
                element.dimensions = element.dimensions.saturating_sub(1);
                Some(element)
            }
            // `names[0]` of a Kotlin value is what its `get` operator returns.
            "index_expression" => {
                let indexed = expression.children.first()?;
                let receiver = self.type_of_expression(indexed, from)?;
                let owner = self.members_holder(&receiver, from, indexed.start)?;
                let getter = self
                    .member(&owner, "get", None)
                    .filter(|getter| is_callable(getter.node))?;
                self.type_of_declaration(&getter)
            }
            "string_literal" => Some(Type::named("String")),
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "binary_integer_literal"
            | "octal_integer_literal"
            | "decimal_floating_point_literal"
            | "character_literal"
            | "true"
            | "false" => Some(Type::named(
                features(from.language).literal_type(&expression.kind, &expression.text),
            )),
            // A sign keeps the type of its number (`-1` is an `int`).
            "unary_expression"
                if expression
                    .child("operator")
                    .is_some_and(|operator| matches!(operator.text.as_str(), "-" | "+")) =>
            {
                self.type_of_expression(expression.child("argument")?, from)
            }
            "binary_expression" => {
                // A comparison or a logical operator yields a boolean,
                // whatever its operands are (JLS 15.20, 15.21, 15.23, 15.24).
                if expression.child("operator").is_some_and(|operator| {
                    matches!(
                        operator.text.as_str(),
                        "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||"
                    )
                }) {
                    return Some(Type::named("boolean"));
                }
                let left = expression.child("left")?;
                self.type_of_expression(left, from)
            }
            "super" => {
                let (name, _) = enclosing_type(&from.tree, at)?;
                let declaration = self.type_named(&name, from)?;
                let supertype = self.supertypes(&declaration).into_iter().next()?;
                let mut written = Type::named(&supertype.name.text);
                // `extends AbstractBag<String>`: the arguments it binds.
                let arguments: Option<Vec<Type>> = type_parameter_names(supertype.node)
                    .iter()
                    .map(|name| supertype.bindings.get(name).cloned())
                    .collect();
                written.arguments = arguments.unwrap_or_default();
                Some(written)
            }
            _ => None,
        }
    }

    /// What a generic method returns once its type parameters are bound
    /// by the arguments of the call: `<T> T unwrap(T value)` called with a
    /// `Dog` returns a `Dog`, `listOf("a")` a `List<String>`.
    pub(super) fn inferred_from_arguments(
        &self,
        method: &Found<'_>,
        returned: &Type,
        call: &Syn,
        from: &FileView,
    ) -> Option<Type> {
        if !mentions(returned, &type_parameter_names(method.node)) {
            return None;
        }
        let mut bindings = self.bound_by_arguments(method, call, from).unwrap_or_default();
        // `mutableSetOf<Item>()`: the type arguments written bind the
        // type parameters in order, whatever the arguments tell.
        if let Some(written) = call.first("type_arguments") {
            for (name, projection) in type_parameter_names(method.node)
                .into_iter()
                .zip(written.all("type_projection"))
            {
                if let Some(inner) = projection.children.first() {
                    bindings.insert(name, type_of_node(inner));
                }
            }
        }
        if let Some(trailing) = call.first("annotated_lambda") {
            self.bind_trailing_lambda_result(method, trailing, from, &mut bindings);
        }
        if bindings.is_empty() {
            return None;
        }
        Some(substituted(returned.clone(), &bindings))
    }

    /// The type a Kotlin trailing lambda gives to the result of its function
    /// type: `map { it.name }` binds the `R` of `(T) -> R` to `String`.
    fn bind_trailing_lambda_result(
        &self,
        method: &Found<'_>,
        trailing: &Syn,
        from: &FileView,
        bindings: &mut Bindings,
    ) {
        let introduced = type_parameter_names(method.node);
        let Some(function) = parameters_of(method.node)
            .last()
            .and_then(|parameter| parameter.child("type"))
            .filter(|written| written.kind == "function_type")
        else {
            return;
        };
        let after_parameters = function
            .children
            .iter()
            .skip_while(|child| child.kind != "function_type_parameters")
            .skip(1);
        let Some(result) = after_parameters
            .filter(|child| {
                matches!(
                    child.kind.as_str(),
                    "type_identifier" | "generic_type" | "scoped_type_identifier"
                )
            })
            .last()
            .map(type_of_node)
        else {
            return;
        };
        let Some(given) = trailing
            .first("lambda_literal")
            .and_then(|lambda| self.lambda_result(lambda, from))
        else {
            return;
        };
        unify(&result, &given, &introduced, bindings);
    }

    /// The type parameters of a generic method that the arguments of a
    /// call to it bind: `<T> T unwrap(T value)` called with a `Dog` binds
    /// `T` to `Dog`.
    pub(super) fn bound_by_arguments(
        &self,
        method: &Found<'_>,
        call: &Syn,
        from: &FileView,
    ) -> Option<Bindings> {
        let introduced = type_parameter_names(method.node);
        let passed: Vec<&Syn> = call
            .child("arguments")?
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .collect();
        let mut bindings = Bindings::new();
        let parameters = parameters_of(method.node);
        for (index, argument) in passed.iter().enumerate() {
            // The arguments past the last parameter go to its varargs.
            let Some(parameter) = parameters.get(index.min(parameters.len().saturating_sub(1)))
            else {
                continue;
            };
            let spread = parameter.kind == "spread_parameter";
            if index >= parameters.len() && !spread {
                continue;
            }
            let written = if spread {
                spread_element_type(parameter)
            } else {
                parameter.child("type").map(type_of_node)
            };
            let Some(mut written) = written else {
                continue;
            };
            if !mentions(&written, &introduced) {
                continue;
            }
            // A lambda gives the type its body returns to what its
            // interface's method returns: `map(m -> m.toString())` binds
            // the `R` of `Function<? super T, ? extends R>` to `String`.
            if argument.kind == "lambda_expression" {
                if let Some(returned) = self.lambda_returns(&written, argument, method.file, from) {
                    let wanted = self.functional_return(&written, method.file);
                    if let Some(wanted) = wanted {
                        unify(&wanted, &returned, &introduced, &mut bindings);
                    }
                }
                continue;
            }
            let Some(given) = self.type_of_expression(argument, from) else {
                continue;
            };
            // One varargs argument may be the array itself.
            if spread && given.dimensions > written.dimensions {
                written.dimensions += 1;
            }
            unify(&written, &given, &introduced, &mut bindings);
        }
        Some(bindings)
    }

    /// What the single abstract method of the functional interface
    /// `written` returns, in the type arguments `written` gives it, a
    /// wildcard's bound for a wildcard.
    pub(super) fn functional_return(&self, written: &Type, from: &FileView) -> Option<Type> {
        let interface = self.of_type(written, from)?;
        let method = self
            .with_supertypes(&interface)
            .into_iter()
            .find_map(|owner| {
                members_of(owner.node)
                    .into_iter()
                    .find(|(member, _)| {
                        member.kind == "method_declaration"
                            && member.child("body").is_none()
                            && !member.first("modifiers").is_some_and(|modifiers| {
                                modifiers
                                    .text
                                    .split_whitespace()
                                    .any(|word| matches!(word, "static" | "default"))
                            })
                    })
                    .map(|(member, _)| (member, owner.bindings.clone()))
            })?;
        let returned = method.0.child("type").map(type_of_node)?;
        let returned = substituted(returned, &method.1);
        Some(Type {
            wildcard: None,
            ..returned
        })
    }

    /// The type an expression lambda's body has, where its parameters can
    /// be read without the call around it: `m -> m.toString()`.
    pub(super) fn lambda_returns(
        &self,
        _written: &Type,
        lambda: &Syn,
        _declared_in: &FileView,
        from: &FileView,
    ) -> Option<Type> {
        let body = lambda.child("body")?;
        if body.kind == "block" {
            return None;
        }
        self.type_of_expression(body, from)
    }

    /// The type a Kotlin function with an expression body (`= value`) and no
    /// written return type returns: the type of its value. A function that
    /// calls itself, directly or not, has none.
    pub fn type_of_expression_body(&self, declaration: &Found<'_>) -> Option<Type> {
        thread_local! {
            static DEPTH: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        let node = declaration.node;
        if node.kind != "method_declaration" || node.child("type").is_some() {
            return None;
        }
        let body = node.child("body")?;
        // A block body has its braces; an expression body only the value.
        if body.children.iter().any(|child| child.kind == "{") {
            return None;
        }
        let value = body
            .children
            .iter()
            .find(|child| child.kind == "return_statement")?
            .children
            .first()?;
        if DEPTH.with(|depth| depth.get()) >= 8 {
            return None;
        }
        DEPTH.with(|depth| depth.set(depth.get() + 1));
        let inferred = self.type_of_expression(value, declaration.file);
        DEPTH.with(|depth| depth.set(depth.get() - 1));
        Some(substituted(inferred?, &declaration.bindings))
    }

    /// The type of what a declaration declares: a field's or a local's
    /// written type, a method's return type, a record component's type,
    /// with the type parameters of its class filled in.
    pub fn type_of_declaration(&self, declaration: &Found<'_>) -> Option<Type> {
        // The name in `val circle = make()` is found as its declarator, which
        // writes no type: the declaration around it does, as at a use.
        if declaration.node.kind == "variable_declarator" {
            let path = path_to(&declaration.file.tree, declaration.node.start);
            let owner = path.iter().rev().find(|node| {
                matches!(
                    node.kind.as_str(),
                    "local_variable_declaration" | "field_declaration"
                )
            })?;
            return self.type_of_declaration(&Found {
                node: owner,
                ..declaration.clone()
            });
        }
        let node = declaration.node;
        let written = match node.kind.as_str() {
            "method_declaration" => match node.child("type") {
                Some(written) => Some(type_of_node(written)),
                None => return self.type_of_expression_body(declaration),
            },
            "catch_formal_parameter" => node
                .child("type")
                .or_else(|| {
                    node.first("catch_type")
                        .and_then(|caught| caught.children.first())
                })
                .map(type_of_node),
            "formal_parameter"
            | "field_declaration"
            | "local_variable_declaration"
            | "resource"
            | "type_pattern" => node.child("type").map(type_of_node),
            // `String... names` is a `String[]`.
            "spread_parameter" => spread_element_type(node)
                .map(|element| features(declaration.file.language).variadic_type(element)),
            "instanceof_expression" | "lambda_expression" => self.inferred(declaration),
            // A Kotlin lambda's parameter: written, or what the call gives.
            "variable_declaration" => {
                return self.kotlin_lambda_parameter_type(declaration);
            }
            "enum_constant" => Some(Type::named(
                &enclosing_type(&declaration.file.tree, node.start)?.0,
            )),
            "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration" => Some(Type::named(&node.child("name")?.text)),
            _ => node.child("type").map(type_of_node),
        }?;
        let written = if written.name == "var" {
            let inferred = self.inferred(declaration);
            // What a Kotlin initializer builds is named where it is written:
            // `FilePeek` of `val peek = FilePeek()` is the class its file
            // imports, whatever file reads the property.
            match inferred {
                Some(inferred)
                    if features(declaration.file.language)
                        .anchors_inferred_types_at_declaration() =>
                {
                    let mut variables = type_parameter_names(node);
                    for enclosing in path_to(&declaration.file.tree, node.start) {
                        variables.extend(type_parameter_names(enclosing));
                    }
                    self.anchored(inferred, declaration.file, &variables)
                }
                Some(inferred) => inferred,
                None => written,
            }
        } else if features(declaration.file.language).anchors_written_types_at_declaration()
            && !declares_its_own_name(node)
        {
            // Read where it is written: `Node` in a file importing
            // `org.demo.Node` is that one, wherever the declaration is used.
            let mut variables = type_parameter_names(node);
            for enclosing in path_to(&declaration.file.tree, node.start) {
                variables.extend(type_parameter_names(enclosing));
            }
            self.anchored(written, declaration.file, &variables)
        } else {
            written
        };
        Some(substituted(written, &declaration.bindings))
    }

    /// `written` with the qualifier of the type each name means in `file`,
    /// type variables left as they are.
    pub(super) fn anchored(
        &self,
        mut written: Type,
        file: &FileView,
        variables: &[String],
    ) -> Type {
        written.arguments = std::mem::take(&mut written.arguments)
            .into_iter()
            .map(|argument| self.anchored(argument, file, variables))
            .collect();
        // A function type names no class: its parts are anchored where they
        // are used (`lambda_function`).
        if written.qualifier.is_some()
            || written.name == "?"
            || is_function_type(&written.name)
            || variables.contains(&written.name)
        {
            return written;
        }
        if let Some(found) = self.type_named(&written.name, file) {
            let qualified = self.qualified_type_name(found.file, found.node);
            written.qualifier = qualified
                .rsplit_once('.')
                .map(|(qualifier, _)| qualifier.to_owned());
        }
        written
    }

    /// What a `var` is: the type of the expression it is given. An
    /// `instanceof` pattern is the type it tests for, and a lambda
    /// parameter the type its functional interface gives it.
    pub(super) fn inferred(&self, declaration: &Found<'_>) -> Option<Type> {
        if declaration.node.kind == "instanceof_expression" {
            return declaration.node.child("right").map(type_of_node);
        }
        if declaration.node.kind == "lambda_expression" {
            return self.lambda_parameter_type(declaration);
        }
        // `for (var name : names)`: what `names` holds.
        if declaration.node.kind == "enhanced_for_statement" {
            let iterated =
                self.type_of_expression(declaration.node.child("value")?, declaration.file)?;
            return self.element_type(&iterated, declaration.file);
        }
        let declarator = declaration
            .node
            .all("variable_declarator")
            .find(|declarator| {
                declarator
                    .child("name")
                    .is_some_and(|name| name.text == declaration.name.text)
            })?;
        let Some(value) = declarator.child("value") else {
            return self.delegated_type(declaration);
        };
        self.type_of_expression(value, declaration.file)
    }

    /// What a Kotlin property delegated to `lazy { … }` is: the type of
    /// the last expression of the lambda.
    pub(super) fn delegated_type(&self, declaration: &Found<'_>) -> Option<Type> {
        let delegate = declaration.node.first("property_delegate")?;
        let lazy = delegate.children.iter().find(|child| {
            child.kind == "method_invocation"
                && child.child("name").is_some_and(|name| name.text == "lazy")
        })?;
        let lambda = lazy.first("annotated_lambda")?.first("lambda_literal")?;
        self.lambda_result(lambda, declaration.file)
    }

    /// The type of the last expression of a Kotlin lambda.
    pub(super) fn lambda_result(&self, lambda: &Syn, from: &FileView) -> Option<Type> {
        let last = lambda.children.iter().rfind(|child| {
            !matches!(child.kind.as_str(), "{" | "}" | "->" | "lambda_parameters")
        })?;
        let last = if last.kind == "expression_statement" {
            first_expression(last)?
        } else {
            last
        };
        self.type_of_expression(last, from)
    }

    /// What an enhanced `for` takes out of a value of type `iterated`: an
    /// array's element, or the `T` of the `Iterable<T>` it is.
    pub(super) fn element_type(&self, iterated: &Type, from: &FileView) -> Option<Type> {
        if iterated.dimensions > 0 {
            return Some(Type {
                dimensions: iterated.dimensions - 1,
                ..iterated.clone()
            });
        }
        let declaration = self.of_type(iterated, from)?;
        let iterable = self
            .with_supertypes(&declaration)
            .into_iter()
            .find(|found| found.name.text == "Iterable" && found.file.library)?;
        let parameter = type_parameter_names(iterable.node).into_iter().next()?;
        let element = iterable.bindings.get(&parameter)?.clone();
        // `Iterable<? extends Shape>` gives a `Shape`.
        Some(Type {
            wildcard: None,
            ..element
        })
        .filter(|element| element.name != "?")
    }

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

    /// The type the functional interface of a lambda gives the parameter
    /// at `declaration`: the single method's parameter in that position.
    pub(super) fn lambda_parameter_type(&self, declaration: &Found<'_>) -> Option<Type> {
        let lambda = declaration.node;
        let parameters = lambda.child("parameters")?;
        let names: Vec<&Syn> = parameters
            .walk()
            .into_iter()
            .filter(|node| is_identifier(node))
            .collect();
        let at = names
            .iter()
            .position(|named| named.start == declaration.name.start)?;
        let expected = self.expected_type_of(lambda, declaration.file)?;
        let interface = self.of_type(&expected, declaration.file)?;
        let (method, _) = members_of(interface.node)
            .into_iter()
            .find(|(member, _)| member.kind == "method_declaration")?;
        let parameter = parameters_of(method).get(at).copied()?;
        let written = parameter.child("type").map(type_of_node)?;
        Some(substituted(written, &interface.bindings))
    }

    /// The method a lambda implements: the abstract method of the
    /// functional interface it is wanted as (`run` of a `Runnable`).
    pub fn lambda_method<'a>(&'a self, lambda: &Syn, file: &'a FileView) -> Option<Found<'a>> {
        let expected = self.expected_type_of(lambda, file)?;
        let interface = self.of_type(&expected, file)?;
        self.abstract_method_of(&interface)
    }

    /// The one abstract method of a functional interface or one of its
    /// supertypes.
    fn abstract_method_of<'a>(&'a self, interface: &Found<'a>) -> Option<Found<'a>> {
        for owner in self.with_supertypes(interface) {
            let abstract_method = members_of(owner.node).into_iter().find(|(member, _)| {
                let modifiers = member
                    .first("modifiers")
                    .map(|modifiers| modifiers.text.as_str())
                    .unwrap_or_default();
                member.kind == "method_declaration"
                    && member.child("body").is_none()
                    && !modifiers
                        .split_whitespace()
                        .any(|word| matches!(word, "static" | "default" | "private"))
            });
            if let Some((member, name)) = abstract_method {
                return Some(Found {
                    file: owner.file,
                    node: member,
                    name,
                    bindings: owner.bindings.clone(),
                });
            }
        }
        None
    }

    /// The parameter types of the interface a Kotlin lambda is the body of
    /// as a SAM constructor: `Visitor { circle -> … }` gives `visit`'s.
    pub(super) fn sam_constructor_parameters(&self, lambda: &Syn, from: &FileView) -> Option<Vec<Type>> {
        let path = path_to(&from.tree, lambda.start);
        let index = path.iter().rposition(|node| std::ptr::eq(*node, lambda))?;
        let call = *path.get(index.checked_sub(2)?)?;
        if call.kind != "method_invocation" || call.child("object").is_some() {
            return None;
        }
        let interface = self
            .type_named(&call.child("name")?.text, from)
            .filter(|found| is_type_declaration(found.node))?;
        let method = self.abstract_method_of(&interface)?;
        Some(
            parameters_of(method.node)
                .into_iter()
                .filter_map(|parameter| parameter.child("type").map(type_of_node))
                .map(|written| substituted(written, &method.bindings))
                .collect(),
        )
    }

    /// The type of the parameter at `at` of a method or constructor.
    pub(super) fn parameter_type_at(&self, callee: &Found<'_>, at: usize) -> Option<Type> {
        let parameter = *parameters_of(callee.node).get(at)?;
        let written = parameter.child("type").map(type_of_node)?;
        let written = self.anchored_in_callee(callee, written);
        Some(substituted(written, &callee.bindings))
    }

    /// `written`, a type the callee writes, read in the callee's file: its
    /// type variables stay, every other name means what that file means.
    fn anchored_in_callee(&self, callee: &Found<'_>, written: Type) -> Type {
        let mut variables = type_parameter_names(callee.node);
        for enclosing in path_to(&callee.file.tree, callee.node.start) {
            variables.extend(type_parameter_names(enclosing));
        }
        self.anchored(written, callee.file, &variables)
    }

    /// What an argument of a method call is wanted as, as jdtls reads it:
    /// the type of the parameter at its position of the overload the call
    /// resolves to, the types the other overloads of the name have at that
    /// position (whatever the number of arguments written), and the name of
    /// the first overload declared with a parameter there. One resolution
    /// of the call serves all three.
    pub(crate) fn argument_wanted(
        &self,
        expression: &Syn,
        file: &FileView,
    ) -> Option<ArgumentWanted> {
        let path = path_to(&file.tree, expression.start);
        let list = path.iter().rposition(|node| node.kind == "argument_list")?;
        let call = path.get(list.checked_sub(1)?)?;
        if call.kind != "method_invocation" {
            return None;
        }
        let at = path[list]
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .position(|argument| {
                argument.start == expression.start && argument.end == expression.end
            })?;
        let callee = self.invoked(call, file)?;
        let own = self.parameter_type_at(&callee, at);
        let mut wanted = ArgumentWanted {
            own,
            others: Vec::new(),
            name: None,
        };
        let owner = path_to(&callee.file.tree, callee.node.start)
            .into_iter()
            .rev()
            .find(|node| is_type_declaration(node))
            .and_then(|node| self.declared(callee.file, node));
        let Some(owner) = owner else {
            return Some(wanted);
        };
        let mut overloads = Vec::new();
        self.members_named(&owner, &callee.name.text, &mut overloads, &mut 0);
        for overload in overloads
            .iter()
            .filter(|overload| overload.node.kind == "method_declaration")
        {
            let overload = Found {
                bindings: callee.bindings.clone(),
                ..overload.clone()
            };
            if wanted.name.is_none()
                && let Some(parameter) = parameters_of(overload.node).get(at)
                && let Some(name) = parameter.child("name")
            {
                wanted.name = Some(name.text.clone());
            }
            if let Some(found) = self.parameter_type_at(&overload, at)
                && wanted.own.as_ref().map(Type::written) != Some(found.written())
                && !wanted
                    .others
                    .iter()
                    .any(|known| known.written() == found.written())
            {
                wanted.others.push(found);
            }
        }
        Some(wanted)
    }

    /// The type an expression is wanted as: what the method it is returned
    /// from returns, or what the variable it is assigned to is declared as.
    pub(crate) fn expected_type_of(&self, expression: &Syn, file: &FileView) -> Option<Type> {
        let path = path_to(&file.tree, expression.start);
        for (index, ancestor) in path.iter().enumerate().rev() {
            match ancestor.kind.as_str() {
                // A statement of a block (the body of a lambda assigned to a
                // variable, a class body of an anonymous class) is wanted as
                // nothing: the variable it sits in is not what it yields.
                "block" | "class_body" => return None,
                // The last statement of a Kotlin lambda is wanted as what
                // the lambda gives back, `Boolean` of `(T) -> Boolean`; the
                // others as nothing.
                "lambda_literal"
                    if !(ancestor.start == expression.start && ancestor.end == expression.end) =>
                {
                    let last = ancestor
                        .children
                        .iter()
                        .rev()
                        .find(|child| !matches!(child.kind.as_str(), "{" | "}" | "->"))?;
                    if last.start != path.get(index + 1)?.start || last.kind == "lambda_parameters" {
                        return None;
                    }
                    return self.lambda_wanted_result(ancestor, file);
                }
                // An argument is wanted as the parameter it is passed to.
                "argument_list" => {
                    let arguments: Vec<&Syn> = ancestor
                        .children
                        .iter()
                        .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                        .collect();
                    let at = arguments.iter().position(|argument| {
                        argument.start == expression.start && argument.end == expression.end
                    })?;
                    let call = *path.get(index.checked_sub(1)?)?;
                    let callee = match call.kind.as_str() {
                        "method_invocation" => self.invoked(call, file),
                        "object_creation_expression" => self.created(call, file),
                        "explicit_constructor_invocation" => self.chained(call, file),
                        _ => None,
                    }?;
                    return self.parameter_type_at(&callee, at);
                }
                // Whatever stands in a condition is wanted as a `boolean`,
                // as JDT reads it: `if (text.c|(…) == c)` ranks `contains`
                // first. JDT reads only the text before the cursor: a
                // parenthesis opened inside the condition (`if (!(x.|`)
                // ends this rule.
                "parenthesized_expression"
                    if expression.kind != "lambda_expression"
                        && index > 0
                        && !path[index + 1..]
                            .iter()
                            .any(|inner| inner.kind == "parenthesized_expression")
                        && matches!(
                            path[index - 1].kind.as_str(),
                            "if_statement" | "while_statement" | "do_statement"
                        )
                        && path[index - 1]
                            .child("condition")
                            .is_some_and(|condition| std::ptr::eq(condition, *ancestor)) =>
                {
                    return Some(Type::named("boolean"));
                }
                // A condition of a Kotlin `if` or `while` is wanted as a
                // `Boolean`, unless it is an argument of a call inside it.
                "if_expression" | "while_statement"
                    if ancestor.child("condition").is_some_and(|condition| {
                        condition.start <= expression.start
                            && expression.end <= condition.end
                            && !path[index + 1..].iter().any(|inner| {
                                inner.start >= condition.start
                                    && matches!(inner.kind.as_str(), "value_arguments" | "lambda_literal")
                            })
                    }) =>
                {
                    return Some(Type::named("Boolean"));
                }
                // A condition the parser could not close (`if (value.na|`)
                // is wanted as a `Boolean` all the same.
                "ERROR"
                    if ancestor.children.windows(3).any(|part| {
                        matches!(part[0].kind.as_str(), "if" | "while")
                            && part[1].kind == "("
                            && part[2].start == expression.start
                            && part[2].end == expression.end
                    }) =>
                {
                    return Some(Type::named("Boolean"));
                }
                // A condition of a `when` without a subject is wanted as a
                // `Boolean`, unless it is an argument of a call inside it.
                "when_entry"
                    if index > 0
                        && path[index - 1].kind == "when_expression"
                        && path[index - 1].first("when_subject").is_none()
                        && ancestor.child("condition").is_some_and(|condition| {
                            condition.start <= expression.start
                                && expression.end <= condition.end
                                && !path[index + 1..].iter().any(|inner| {
                                    inner.start >= condition.start
                                        && matches!(
                                            inner.kind.as_str(),
                                            "value_arguments" | "lambda_literal"
                                        )
                                })
                        }) =>
                {
                    return Some(Type::named("Boolean"));
                }
                // JLS 15.23, 15.24: an operand of `&&` or `||` is a
                // `boolean`, also in parentheses, as jdtls ranks it.
                "binary_expression"
                    if features(file.language).offers_jdt_completion_extras()
                        && ancestor
                            .child("operator")
                            .is_some_and(|operator| matches!(operator.text.as_str(), "&&" | "||"))
                        && path[index + 1..]
                            .iter()
                            .take_while(|node| {
                                node.start != expression.start || node.end != expression.end
                            })
                            .all(|node| node.kind == "parenthesized_expression") =>
                {
                    return Some(Type::named("boolean"));
                }
                // A Kotlin operand of a comparison is wanted as the type of
                // the other operand (`Collections.i| != -1` wants an `Int`).
                "binary_expression"
                    if features(file.language).wants_type_of_other_operand()
                        && ancestor.child("operator").is_some_and(|operator| {
                            matches!(operator.text.as_str(), "==" | "!=" | "<" | "<=" | ">" | ">=")
                        }) =>
                {
                    let other = [ancestor.child("left"), ancestor.child("right")]
                        .into_iter()
                        .flatten()
                        .find(|side| side.start != expression.start || side.end != expression.end);
                    if let Some(found) = other.and_then(|side| self.type_of_expression(side, file)) {
                        return Some(found);
                    }
                }
                // The right side of `node = node.|` is wanted as what the
                // left side is.
                "assignment_expression" => {
                    let left = ancestor.child("left")?;
                    let right = ancestor.child("right")?;
                    if ancestor
                        .child("operator")
                        .is_some_and(|operator| operator.text != "=")
                        || right.start != expression.start
                        || right.end != expression.end
                    {
                        return None;
                    }
                    return self.type_of_expression(left, file);
                }
                // The getter of a property is wanted as the property's type.
                "getter" => {
                    let property = path[..index]
                        .iter()
                        .rev()
                        .find(|node| node.kind == "field_declaration")?;
                    return property.child("type").map(type_of_node);
                }
                "return_statement" => {
                    // JLS 15.21: an operand of `==` or `!=` is not what is
                    // returned; jdtls wants no type of it there.
                    if features(file.language).offers_jdt_completion_extras()
                        && is_an_equality_operand(&path[index + 1..], expression)
                    {
                        return None;
                    }
                    let method = path
                        .iter()
                        .rev()
                        .find(|node| node.kind == "method_declaration")?;
                    return method.child("type").map(type_of_node);
                }
                // A default value (`val dueOn: LocalDate = borrowedOn.|`) is
                // wanted as the type of its parameter.
                "formal_parameter" => return ancestor.child("type").map(type_of_node),
                "variable_declarator" => {
                    let declaration = path.iter().rev().find(|node| {
                        matches!(
                            node.kind.as_str(),
                            "local_variable_declaration" | "field_declaration"
                        )
                    })?;
                    // `var` says no type: nothing is wanted.
                    return declaration
                        .child("type")
                        .map(type_of_node)
                        .filter(|written| written.name != "var");
                }
                _ => {}
            }
        }
        None
    }

    /// The declaration of a type, by the type as written.
    /// What declares the members of an expression's type, read where the
    /// expression is written: a type, or a type variable in scope there
    /// (`E e` of `<E extends Enum<E> & EnumIf<V>>`), whose members are
    /// its bounds'.
    pub(super) fn members_holder<'a>(
        &'a self,
        receiver: &Type,
        from: &'a FileView,
        at: Position,
    ) -> Option<Found<'a>> {
        self.of_type(receiver, from).or_else(|| {
            let variable = receiver.qualifier.is_none()
                && receiver.arguments.is_empty()
                && receiver.dimensions == 0;
            variable
                .then(|| self.name_in_scope(&receiver.name, from, at))
                .flatten()
                .filter(|found| found.node.kind == "type_parameter")
        })
    }

    /// The type whose extensions a value of type `receiver`, written at
    /// `at`, has: the receiver itself, or where it is a type variable in
    /// scope (`T` of `<T : CharSequence>`) the erasure of its bound.
    pub(super) fn extension_receiver(
        &self,
        receiver: &Type,
        from: &FileView,
        at: Position,
    ) -> Type {
        if self.of_type(receiver, from).is_some() {
            return receiver.clone();
        }
        let bound = self
            .members_holder(receiver, from, at)
            .and_then(|variable| {
                let bound = erased_bound_of(variable.node)?;
                Some(self.anchored(bound, variable.file, &[]))
            });
        match bound {
            Some(mut bound) => {
                bound.dimensions = receiver.dimensions;
                bound
            }
            None => receiver.clone(),
        }
    }

    pub fn of_type<'a>(&'a self, written: &Type, from: &'a FileView) -> Option<Found<'a>> {
        // A platform type (`StackTraceElement!`) is the type it marks.
        if let Some(name) = written.name.strip_suffix('!') {
            let platform = Type {
                name: name.to_owned(),
                ..written.clone()
            };
            return self.of_type(&platform, from);
        }
        let qualified = written
            .qualifier
            .as_ref()
            .and_then(|qualifier| self.type_named(&format!("{qualifier}.{}", written.name), from));
        // A name qualified by a package (`org.codehaus.jettison.json.JSONArray`)
        // is that package's type or none: not another type of its simple
        // name (fastjson's JSONArray) when the package is not on the
        // classpath. One qualified by a type (`Map.Entry`) may be a member
        // the type inherits, found by its simple name.
        let by_package = written
            .qualifier
            .as_deref()
            .and_then(|qualifier| qualifier.chars().next())
            .is_some_and(char::is_lowercase);
        let mut declaration = match qualified {
            Some(declaration) => declaration,
            None if by_package => return None,
            None => self.type_named(&written.name, from)?,
        };
        // A library `expect` type is the type its JVM `actual` alias names.
        if let Some(actual) = self.actual_type_of(&declaration, from) {
            declaration = actual;
        }
        declaration.bindings = bound(declaration.node, &written.arguments);
        // A bare `?` stands for its parameter's bound, as javac captures
        // it: `Builder<?, ?>` of `Builder<C extends X, B extends Builder<C, B>>`
        // has an `X` and a `Builder`.
        let captured: Vec<(String, Type)> = declaration
            .bindings
            .iter()
            .filter(|(_, given)| {
                given.name == "?" && given.wildcard.is_none() && given.arguments.is_empty()
            })
            .filter_map(|(name, _)| Some((name.clone(), erased_bound(declaration.node, name)?)))
            .collect();
        for (name, bound) in captured {
            let bound = self.anchored(bound, declaration.file, &[]);
            declaration.bindings.insert(name, bound);
        }
        Some(declaration)
    }

    /// What a call returns where it is a type variable nothing binds: the
    /// erasure of its bound, as javac reads the raw type's member. `B
    /// name(String)` of a raw `Builder<C, B extends Builder<C, B>>` is a
    /// `Builder`.
    pub(super) fn unbound_variable_erased(&self, method: &Found<'_>, returned: Type) -> Type {
        if returned.qualifier.is_some()
            || !returned.arguments.is_empty()
            || method.bindings.contains_key(&returned.name)
        {
            return returned;
        }
        let written = method.node.child("type").map(type_of_node);
        if written.is_none_or(|written| {
            written.name != returned.name || written.dimensions != returned.dimensions
        }) {
            return returned;
        }
        // A member Lombok generates sits at its annotation, outside the
        // builder class declaring it: that class is found as the one whose
        // body holds the member.
        let holder = method
            .node
            .is_generated()
            .then(|| {
                nested_types(&method.file.tree)
                    .into_iter()
                    .rev()
                    .find(|declaration| {
                        declaration.child("body").is_some_and(|body| {
                            body.children
                                .iter()
                                .any(|member| std::ptr::eq(member, method.node))
                        })
                    })
            })
            .flatten();
        let declaring = std::iter::once(method.node)
            .chain(holder)
            .chain(
                path_to(&method.file.tree, method.node.start)
                    .into_iter()
                    .rev(),
            )
            .find(|node| type_parameter_names(node).contains(&returned.name));
        let Some(bound) = declaring.and_then(|node| erased_bound(node, &returned.name)) else {
            return returned;
        };
        let mut erased = self.anchored(bound, method.file, &[]);
        erased.dimensions = returned.dimensions;
        erased
    }
}

/// Whether the expression is inside an operand of `==` or `!=` of the path.
fn is_an_equality_operand(path: &[&Syn], expression: &Syn) -> bool {
    path.iter()
        .take_while(|node| node.start != expression.start || node.end != expression.end)
        .any(|node| {
            node.kind == "binary_expression"
                && node
                    .child("operator")
                    .is_some_and(|operator| matches!(operator.text.as_str(), "==" | "!="))
        })
}

/// What a branch of a Kotlin `if` evaluates to: its last statement.
/// Whether a declaration's type is its own name (`class Node` is `Node`).
/// That name is not written where a file reads it, so it is not anchored
/// there: a file may import another `Node`.
fn declares_its_own_name(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "class_declaration" | "record_declaration" | "interface_declaration" | "enum_declaration" | "enum_constant"
    )
}

fn branch_value(branch: &Syn) -> Option<&Syn> {
    if branch.kind != "block" {
        return Some(branch);
    }
    let last = branch.children.iter().rev().find(|child| {
        !matches!(
            child.kind.as_str(),
            "{" | "}" | "comment" | "block_comment" | "line_comment"
        )
    })?;
    if last.kind == "expression_statement" {
        last.children.first()
    } else {
        Some(last)
    }
}
