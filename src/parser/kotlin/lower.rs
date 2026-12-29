//! A Kotlin tree, lowered to the Java shape the semantic layer reads.
//!
//! The semantic layer names its nodes after the Java grammar, so a Kotlin
//! tree is lowered into the Java shape it means: a `fun` is a
//! `method_declaration` with its parameters, return type and body under
//! the same fields, a property is a field or a local, `a.b(c)` is a
//! `method_invocation`. Spans and texts stay the Kotlin source's, so every
//! position still points into the file as written. What has no Java
//! counterpart keeps its own kind, and the layer above passes over it.

use crate::parser::{Position, Syn};

/// A Kotlin tree as the Java-shaped tree the semantic layer reads.
pub fn lower(root: &Syn) -> Syn {
    let mut lowered = lower_node(root, Context::File);
    unquote_names(&mut lowered);
    lowered
}

/// A name written in backticks (`` `is` ``) is the name inside them: that is
/// what a declaration, a call and a library's Java method are looked up by.
/// Its positions still span the backticks.
fn unquote_names(node: &mut Syn) {
    if node.kind == "identifier" && node.children.is_empty() {
        if let Some(inner) = node
            .text
            .strip_prefix('`')
            .and_then(|text| text.strip_suffix('`'))
        {
            node.text = inner.to_owned();
        }
        return;
    }
    for child in &mut node.children {
        unquote_names(child);
    }
}

/// Where a node sits: a property is a field in a class body, a local in a
/// block.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Context {
    File,
    Body,
    Block,
}

fn lower_node(node: &Syn, context: Context) -> Syn {
    if matches!(node.kind.as_str(), "call_expression" | "navigation_expression")
        && let Some(hoisted) = hoist_prefix(node)
    {
        return lower_node(&hoisted, context);
    }
    match node.kind.as_str() {
        "source_file" => renamed(node, "program", context),
        "package_header" => package_declaration(node),
        "import" if !node.children.is_empty() => import(node),
        "class_declaration" | "object_declaration" => class(node),
        "companion_object" => {
            let mut lowered = renamed(node, "companion_object", Context::Body);
            lowered.field = node.field.clone();
            lowered
        }
        "class_body" | "enum_class_body" => body(node, &node.kind),
        "property_declaration" => property(node, context),
        "function_declaration" => function(node),
        "block" => block(node),
        "catch_block" => catch_block(node),
        "call_expression" => call(node),
        "infix_expression" => infix_call(node, context),
        "object_literal" => object_literal(node),
        "binary_expression" => generic_call_with_lambda(node)
            .unwrap_or_else(|| renamed(node, "binary_expression", context)),
        "navigation_expression" => navigation(node),
        "return_expression" => {
            let mut lowered = renamed(node, "return_statement", context);
            lowered.field = node.field.clone();
            lowered
        }
        "assignment" => assignment(node),
        "for_statement" if node.first("variable_declaration").is_some() => for_each(node),
        "this_expression" => leaf(node, "this"),
        "super_expression" => leaf(node, "super"),
        "number_literal" => leaf(node, "decimal_integer_literal"),
        "float_literal" => leaf(node, "decimal_floating_point_literal"),
        "character_literal" => leaf(node, "character_literal"),
        "boolean_literal" => leaf(node, node.text.trim()),
        "user_type" | "nullable_type" | "non_nullable_type" => written_type(node),
        "type_parameters" => type_parameters(node),
        "string_literal" => string_literal(node, context),
        _ => renamed(node, &node.kind, context),
    }
}

/// The grammar reads `!a.m(1)` as `(!a).m(1)`; Kotlin binds a prefix
/// operator weaker than `.` and a call, so it is `!(a.m(1))`. A call or a
/// navigation that starts with a prefix operator becomes that operator
/// applied to the call or navigation without it.
fn hoist_prefix(node: &Syn) -> Option<Syn> {
    let first = node.children.first()?;
    let (operator, inner) = if first.kind == "unary_expression" {
        let operator = first.children.first().filter(|operator| {
            operator.field.as_deref() == Some("operator")
                && matches!(operator.kind.as_str(), "!" | "-" | "+" | "++" | "--")
        })?;
        (operator.clone(), first.child("argument")?.clone())
    } else if matches!(first.kind.as_str(), "call_expression" | "navigation_expression") {
        let hoisted = hoist_prefix(first)?;
        (hoisted.children.first()?.clone(), hoisted.children.get(1)?.clone())
    } else {
        return None;
    };
    let mut rest = node.clone();
    rest.start = inner.start;
    rest.text = slice(node, inner.start, node.end);
    rest.children[0] = inner;
    rest.field = Some("argument".to_owned());
    let mut unary = node.clone();
    unary.kind = "unary_expression".to_owned();
    unary.start = operator.start;
    unary.text = slice(node, operator.start, node.end);
    unary.children = vec![operator, rest];
    Some(unary)
}

/// The node under another kind, its children lowered.
fn renamed(node: &Syn, kind: &str, context: Context) -> Syn {
    Syn {
        kind: kind.to_owned(),
        field: node.field.clone(),
        text: node.text.clone(),
        start: node.start,
        end: node.end,
        children: node
            .children
            .iter()
            .map(|child| lower_node(child, context))
            .collect(),
    }
}

/// The node under another kind, without its children.
fn leaf(node: &Syn, kind: &str) -> Syn {
    Syn {
        kind: kind.to_owned(),
        field: node.field.clone(),
        text: node.text.clone(),
        start: node.start,
        end: node.end,
        children: Vec::new(),
    }
}

fn with_field(mut node: Syn, field: &str) -> Syn {
    node.field = Some(field.to_owned());
    node
}

/// A node spanning `children`, made for the Java shape.
fn spanning(kind: &str, field: Option<&str>, source: &Syn, children: Vec<Syn>) -> Syn {
    let start = children.first().map_or(source.start, |child| child.start);
    let end = children.last().map_or(source.end, |child| child.end);
    Syn {
        kind: kind.to_owned(),
        field: field.map(str::to_owned),
        text: slice(source, start, end),
        start,
        end,
        children,
    }
}

/// The source between two positions inside `node`.
fn slice(node: &Syn, start: Position, end: Position) -> String {
    let mut text = String::new();
    let mut at = node.start;
    for character in node.text.chars() {
        if at >= end {
            break;
        }
        if at >= start {
            text.push(character);
        }
        if character == '\n' {
            at.line += 1;
            at.column = 0;
        } else {
            at.column += character.len_utf16() as u32;
        }
    }
    text
}

fn is_punctuation(node: &Syn) -> bool {
    node.children.is_empty() && !node.text.chars().any(char::is_alphanumeric)
}

/// `package com.demo` as Java's `package_declaration`.
fn package_declaration(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "package_declaration");
    lowered.children = node
        .children
        .iter()
        .map(|child| match child.kind.as_str() {
            "qualified_identifier" if child.text.contains('.') => {
                renamed(child, "scoped_identifier", Context::File)
            }
            "qualified_identifier" => leaf(child, "identifier"),
            _ => lower_node(child, Context::File),
        })
        .collect();
    lowered
}

fn import(node: &Syn) -> Syn {
    renamed(node, "import_declaration", Context::File)
}

/// A class, an interface, an enum or an object, by its keywords.
fn class(node: &Syn) -> Syn {
    let is_interface = node.first("interface").is_some();
    let is_enum = node
        .first("modifiers")
        .is_some_and(|modifiers| modifiers.walk().iter().any(|word| word.kind == "enum"));
    let kind = if is_interface {
        "interface_declaration"
    } else if is_enum {
        "enum_declaration"
    } else {
        "class_declaration"
    };
    let mut lowered = leaf(node, kind);
    for child in &node.children {
        match child.kind.as_str() {
            "primary_constructor" => {
                if let Some(parameters) = child.first("class_parameters") {
                    // `class Box @Mark constructor(…)`: the annotations of
                    // the constructor come before its parameters, in a node
                    // of their own: they are not the class's modifiers.
                    if let Some(mut annotations) =
                        child.first("modifiers").and_then(annotations_of)
                    {
                        "constructor_modifiers".clone_into(&mut annotations.kind);
                        lowered.children.push(annotations);
                    }
                    lowered.children.push(class_parameters(parameters));
                }
            }
            "delegation_specifiers" => lowered.children.push(supertypes(child)),
            "class_body" | "enum_class_body" => {
                let body_kind = if is_interface {
                    "interface_body"
                } else if is_enum || child.kind == "enum_class_body" {
                    "enum_body"
                } else {
                    "class_body"
                };
                lowered
                    .children
                    .push(with_field(body(child, body_kind), "body"));
            }
            _ => lowered.children.push(lower_node(child, Context::File)),
        }
    }
    // A secondary constructor is named as Java's is, after its class.
    if let Some(name) = node.child("name").or_else(|| node.first("identifier")) {
        for constructor in lowered
            .children
            .iter_mut()
            .filter(|child| child.kind.ends_with("_body"))
            .flat_map(|body| body.children.iter_mut())
            .filter(|member| member.kind == "constructor_declaration")
        {
            if let Some(written) = constructor
                .children
                .iter_mut()
                .find(|part| part.field.as_deref() == Some("name"))
            {
                written.text.clone_from(&name.text);
            }
        }
    }
    lowered
}

/// `constructor(parameters) : this(…) { … }` as a `constructor_declaration`:
/// its name is where the `constructor` keyword is, and holds the class's
/// name once the class is lowered ([`class`]).
fn secondary_constructor(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "constructor_declaration");
    for child in &node.children {
        match child.kind.as_str() {
            "constructor" => lowered
                .children
                .push(with_field(leaf(child, "identifier"), "name")),
            "function_value_parameters" => lowered.children.push(function_parameters(child)),
            "block" => lowered.children.push(with_field(block(child), "body")),
            _ => lowered.children.push(lower_node(child, Context::Body)),
        }
    }
    lowered
}

/// The annotations among a node's modifiers (`@Mark` of `@Mark constructor`
/// or of `@Mark value: String`), as a `modifiers` node that holds only them.
fn annotations_of(modifiers: &Syn) -> Option<Syn> {
    let annotations: Vec<Syn> = modifiers
        .all("annotation")
        .map(|annotation| lower_node(annotation, Context::File))
        .collect();
    let mut lowered = leaf(modifiers, "modifiers");
    lowered.field = None;
    lowered.children = annotations;
    (!lowered.children.is_empty()).then_some(lowered)
}

/// The parameters of a primary constructor: the class's components.
fn class_parameters(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "formal_parameters");
    lowered.field = Some("parameters".to_owned());
    lowered.children = node
        .children
        .iter()
        .map(|child| match child.kind.as_str() {
            "class_parameter" => parameter(child),
            _ => lower_node(child, Context::File),
        })
        .collect();
    lowered
}

/// `name: Type` as a `formal_parameter` with its `name` and `type`.
fn parameter(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "formal_parameter");
    for child in &node.children {
        let mut child = lower_node(child, Context::File);
        if child.kind == "identifier" && lowered.child("name").is_none() {
            child.field = Some("name".to_owned());
        } else if is_type(&child) && lowered.child("type").is_none() {
            child.field = Some("type".to_owned());
        }
        lowered.children.push(child);
    }
    lowered
}

/// `catch (name: Type) { … }` stays a `catch_block`, which the layer above
/// reads for its block, and gets the `name` and `type` fields a Java
/// `catch_formal_parameter` has: the caught name and the type it is read as.
/// Kotlin specification, Try-expressions: the catch parameter has the type
/// written in its clause (no smart cast), so a Java getter of that type is a
/// property of it.
fn catch_block(node: &Syn) -> Syn {
    let mut lowered = renamed(node, "catch_block", Context::Block);
    let mut named = false;
    let mut typed = false;
    for child in &mut lowered.children {
        if !named && child.kind == "identifier" {
            child.field = Some("name".to_owned());
            named = true;
        } else if !typed && is_type(child) {
            child.field = Some("type".to_owned());
            typed = true;
        }
    }
    lowered
}

fn is_type(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "type_identifier" | "generic_type" | "scoped_type_identifier" | "function_type"
    )
}

/// `: Shape(), Named` as the supertypes Java lists.
fn supertypes(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "super_interfaces");
    for specifier in node.children.iter().filter(|child| !is_punctuation(child)) {
        let written = specifier
            .walk()
            .into_iter()
            .find(|inner| inner.kind == "user_type")
            .map(written_type);
        lowered.children.extend(written);
    }
    lowered
}

/// A type as Java writes one: `Circle` a `type_identifier`, `List<T>` a
/// `generic_type`, `a.B` a `scoped_type_identifier`. `T?` is `T` with a `?` child.
fn written_type(node: &Syn) -> Syn {
    if matches!(node.kind.as_str(), "nullable_type" | "non_nullable_type") {
        // The `suspend` and the annotations written before a type are
        // `type_modifiers`, not the type: `suspend () -> Any?` keeps its
        // function type after them.
        let inner = node
            .children
            .iter()
            .find(|child| !is_punctuation(child) && child.kind != "type_modifiers")
            .map(written_type);
        let marked = node.kind == "nullable_type";
        return match inner {
            Some(mut inner) => {
                inner.field = node.field.clone();
                if marked {
                    // The `?` as a child: `type_of_node` reads it.
                    let mut mark = leaf(node, "?");
                    mark.field = None;
                    inner.children.push(mark);
                }
                inner
            }
            None => leaf(node, "type_identifier"),
        };
    }
    let inner = node.children.iter().find(|child| !is_punctuation(child));
    if let Some(inner) = inner.filter(|_| node.kind == "parenthesized_type") {
        return written_type(inner);
    }
    if node.kind != "user_type" {
        return lower_node(node, Context::File);
    }
    let names: Vec<&Syn> = node.all("identifier").collect();
    let arguments = node.first("type_arguments");
    let name = match names.as_slice() {
        [] => return leaf(node, "type_identifier"),
        [single] => leaf(single, "type_identifier"),
        [first, .., last] => {
            let mut scoped = spanning(
                "scoped_type_identifier",
                None,
                node,
                vec![
                    leaf(first, "type_identifier"),
                    leaf(last, "type_identifier"),
                ],
            );
            scoped.children = node
                .children
                .iter()
                .filter(|child| child.kind != "type_arguments")
                .map(|child| {
                    if child.kind == "identifier" {
                        leaf(child, "type_identifier")
                    } else {
                        leaf(child, &child.kind)
                    }
                })
                .collect();
            scoped
        }
    };
    let Some(arguments) = arguments else {
        let mut name = name;
        name.field = node.field.clone();
        return name;
    };
    let mut lowered_arguments = leaf(arguments, "type_arguments");
    lowered_arguments.children = arguments
        .children
        .iter()
        .map(|child| match child.kind.as_str() {
            "type_projection" => {
                let bound = child.children.iter().find(|inner| {
                    !is_punctuation(inner)
                        && !matches!(
                            inner.kind.as_str(),
                            "type_projection_modifiers" | "variance_modifier"
                        )
                });
                let out = child.children.iter().any(|inner| {
                    inner.kind == "variance_modifier" && inner.text.trim() == "out"
                });
                match bound {
                    // `out E` is the shape of `? extends E`: a read through
                    // it has the type captured for it.
                    Some(bound) if out => {
                        spanning("wildcard", None, child, vec![written_type(bound)])
                    }
                    Some(bound) => written_type(bound),
                    None => leaf(child, "wildcard"),
                }
            }
            _ => leaf(child, &child.kind),
        })
        .collect();
    let mut generic = leaf(node, "generic_type");
    generic.children = vec![name, lowered_arguments];
    generic
}

fn type_parameters(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "type_parameters");
    lowered.field = Some("type_parameters".to_owned());
    lowered.children = node
        .children
        .iter()
        .map(|child| {
            if child.kind != "type_parameter" {
                return leaf(child, &child.kind);
            }
            let mut parameter = leaf(child, "type_parameter");
            for inner in &child.children {
                match inner.kind.as_str() {
                    "identifier" => parameter.children.push(leaf(inner, "type_identifier")),
                    "user_type" | "nullable_type" => {
                        let bound = written_type(inner);
                        parameter
                            .children
                            .push(spanning("type_bound", None, inner, vec![bound]));
                    }
                    _ => parameter.children.push(lower_node(inner, Context::File)),
                }
            }
            parameter
        })
        .collect();
    lowered
}

/// A class body; an enum's entries are its constants.
fn body(node: &Syn, kind: &str) -> Syn {
    let mut lowered = leaf(node, kind);
    lowered.field = node.field.clone();
    lowered.children = node
        .children
        .iter()
        .map(|child| match child.kind.as_str() {
            "secondary_constructor" => secondary_constructor(child),
            "enum_entry" => {
                let mut constant = renamed(child, "enum_constant", Context::Body);
                if let Some(name) = constant
                    .children
                    .iter_mut()
                    .find(|inner| inner.kind == "identifier")
                {
                    name.field = Some("name".to_owned());
                }
                constant
            }
            _ => lower_node(child, Context::Body),
        })
        .collect();
    lowered
}

/// `val name: Type = value`: a field in a class body, a local in a block,
/// each with one declarator. A property written without its type is
/// inferred from its value, as Java's `var` is.
fn property(node: &Syn, context: Context) -> Syn {
    let kind = if context == Context::Block {
        "local_variable_declaration"
    } else {
        "field_declaration"
    };
    let mut lowered = leaf(node, kind);
    let declaration = node.first("variable_declaration");
    let name = declaration.and_then(|declaration| declaration.first("identifier"));
    let written = declaration.and_then(|declaration| {
        declaration
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "identifier") && !is_punctuation(child))
    });
    let assigned = node.children.iter().position(|child| child.kind == "=");
    let value = assigned.and_then(|at| node.children.get(at + 1));
    for child in &node.children {
        match child.kind.as_str() {
            "modifiers" => lowered.children.push(lower_node(child, context)),
            "val" | "var" => {
                lowered.children.push(leaf(child, &child.kind));
                if written.is_none() {
                    let mut inferred = leaf(child, "inferred_type");
                    inferred.text = "var".to_owned();
                    lowered.children.push(with_field(inferred, "type"));
                }
            }
            "variable_declaration" => {
                if let Some(written) = written {
                    lowered
                        .children
                        .push(with_field(written_type(written), "type"));
                }
                let Some(name) = name else { continue };
                let mut parts = vec![with_field(leaf(name, "identifier"), "name")];
                if let Some(value) = value {
                    parts.push(with_field(lower_node(value, Context::Block), "value"));
                }
                let mut declarator =
                    spanning("variable_declarator", Some("declarator"), node, parts);
                // The declarator ends where its value does, or at its name.
                if value.is_none() {
                    declarator.end = name.end;
                    declarator.text = name.text.clone();
                }
                lowered.children.push(declarator);
            }
            _ => {}
        }
    }
    let value_lowered = value.is_some();
    let has_receiver = node.children.iter().any(|child| child.kind == ".");
    // The value sits inside the declarator; anything after it (a getter,
    // a delegate) is kept as it is.
    for child in &node.children {
        let is_part = matches!(
            child.kind.as_str(),
            "modifiers" | "val" | "var" | "variable_declaration" | "="
        ) || (value_lowered && value.is_some_and(|value| value.start == child.start));
        if is_part {
            continue;
        }
        // The type an extension property extends: `Circle` of
        // `val Circle.diameter`.
        let is_receiver = has_receiver
            && matches!(
                child.kind.as_str(),
                "user_type" | "nullable_type" | "non_nullable_type" | "parenthesized_type"
            );
        if is_receiver {
            lowered
                .children
                .push(with_field(written_type(child), "receiver"));
        } else {
            lowered.children.push(lower_node(child, context));
        }
    }
    lowered
}

/// `fun name(parameters): Returned { … }` as a `method_declaration`.
fn function(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "method_declaration");
    let mut after_parameters = false;
    for child in &node.children {
        match child.kind.as_str() {
            "function_value_parameters" => {
                lowered.children.push(function_parameters(child));
                after_parameters = true;
            }
            "function_body" => lowered.children.push(function_body(child)),
            "type_parameters" => lowered.children.push(type_parameters(child)),
            // The type an extension extends: `String` of `fun String.shout()`.
            "user_type" | "nullable_type" | "non_nullable_type" | "parenthesized_type"
                if lowered.child("name").is_none() && !after_parameters =>
            {
                lowered
                    .children
                    .push(with_field(written_type(child), "receiver"));
            }
            "identifier" if lowered.child("name").is_none() => {
                lowered
                    .children
                    .push(with_field(leaf(child, "identifier"), "name"));
            }
            "user_type" | "nullable_type" | "non_nullable_type" | "function_type"
                if after_parameters =>
            {
                lowered
                    .children
                    .push(with_field(written_type(child), "type"));
            }
            _ => lowered.children.push(lower_node(child, Context::Body)),
        }
    }
    lowered
}

/// The parameters of a `fun`; a `vararg` one is spread.
fn function_parameters(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "formal_parameters");
    lowered.field = Some("parameters".to_owned());
    let mut spread = false;
    for child in &node.children {
        match child.kind.as_str() {
            "parameter_modifiers" => {
                spread = child.text.contains("vararg");
                // `@Mark value: String`: the annotations stay in the tree.
                lowered.children.extend(annotations_of(child));
            }
            "parameter" => {
                let mut parameter = parameter(child);
                if spread {
                    parameter.kind = "spread_parameter".to_owned();
                    spread = false;
                }
                lowered.children.push(parameter);
            }
            // `(`, `,`, `=`, and the default value that follows its `=`.
            _ => lowered.children.push(lower_node(child, Context::File)),
        }
    }
    lowered
}

/// A body is a block; `= value` returns the value.
fn function_body(node: &Syn) -> Syn {
    if let Some(block) = node.first("block") {
        return with_field(self::block(block), "body");
    }
    let Some(value) = node.children.iter().find(|child| !is_punctuation(child)) else {
        return with_field(leaf(node, "block"), "body");
    };
    let returned = spanning(
        "return_statement",
        None,
        node,
        vec![lower_node(value, Context::Block)],
    );
    let mut block = leaf(node, "block");
    block.field = Some("body".to_owned());
    block.children = vec![returned];
    block
}

/// A block's statements as Java's: an expression on its own is an
/// expression statement.
fn block(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "block");
    lowered.field = node.field.clone();
    lowered.children = node
        .children
        .iter()
        .map(|child| {
            let statement = lower_node(child, Context::Block);
            let is_statement = is_punctuation(child)
                || matches!(
                    statement.kind.as_str(),
                    "local_variable_declaration"
                        | "return_statement"
                        | "expression_statement"
                        | "class_declaration"
                        | "line_comment"
                        | "block_comment"
                );
            if is_statement {
                statement
            } else {
                spanning("expression_statement", None, child, vec![statement])
            }
        })
        .collect();
    lowered
}

/// `for (item in items) body` as Java's enhanced `for`: the variable has
/// the type it is written with, or the one the iterated value gives it.
fn for_each(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "enhanced_for_statement");
    let declared = node.first("variable_declaration");
    let name = declared.and_then(|declared| declared.first("identifier"));
    let written = declared.and_then(|declared| {
        declared
            .children
            .iter()
            .find(|child| child.kind != "identifier" && !is_punctuation(child))
    });
    let (Some(declared), Some(name)) = (declared, name) else {
        return renamed(node, "for_statement", Context::Block);
    };
    let typed = match written {
        Some(written) => written_type(written),
        None => {
            let mut inferred = leaf(declared, "inferred_type");
            inferred.text = "var".to_owned();
            inferred
        }
    };
    lowered.children.push(with_field(typed, "type"));
    lowered
        .children
        .push(with_field(leaf(name, "identifier"), "name"));
    let after_in = node.children.iter().position(|child| child.kind == "in");
    let rest = after_in.map_or(&[][..], |at| &node.children[at + 1..]);
    let mut parts = rest.iter().filter(|child| child.kind != ")");
    if let Some(value) = parts.next() {
        lowered
            .children
            .push(with_field(lower_node(value, Context::Block), "value"));
    }
    if let Some(body) = parts.next() {
        let statement = if body.kind == "block" {
            block(body)
        } else {
            let inner = lower_node(body, Context::Block);
            spanning("expression_statement", None, body, vec![inner])
        };
        lowered.children.push(with_field(statement, "body"));
    }
    lowered
}

/// `a = b` as an expression statement Java writes the same way.
fn assignment(node: &Syn) -> Syn {
    let expression = renamed(node, "assignment_expression", Context::Block);
    spanning(
        "expression_statement",
        node.field.as_deref(),
        node,
        vec![expression],
    )
}

/// `receiver.name(arguments)` as a `method_invocation`; a call of
/// anything else keeps its own shape.
fn call(node: &Syn) -> Syn {
    let Some(callee) = node.children.first() else {
        return renamed(node, "call_expression", Context::Block);
    };
    // `f(a) { … }` is a call of the call `f(a)` with a trailing lambda: one
    // call, the lambda one of its arguments, as in `f { … }`.
    if callee.kind == "call_expression"
        && node.children.len() > 1
        && node.children[1..]
            .iter()
            .all(|child| child.kind == "annotated_lambda")
    {
        let mut lowered = call(callee);
        if lowered.kind == "method_invocation" {
            lowered.end = node.end;
            lowered.text = node.text.clone();
            lowered.children.extend(
                node.children[1..]
                    .iter()
                    .map(|child| lower_node(child, Context::Block)),
            );
            return lowered;
        }
    }
    let arguments = node
        .first("value_arguments")
        .map(|arguments| with_field(argument_list(arguments), "arguments"));
    let mut lowered = leaf(node, "method_invocation");
    match callee.kind.as_str() {
        "identifier" => {
            lowered
                .children
                .push(with_field(leaf(callee, "identifier"), "name"));
        }
        "navigation_expression" => {
            let Some((object, dot, name)) = navigated(callee) else {
                return renamed(node, "call_expression", Context::Block);
            };
            lowered.children.push(with_field(object, "object"));
            lowered.children.push(dot);
            lowered.children.push(with_field(name, "name"));
        }
        _ => return renamed(node, "call_expression", Context::Block),
    }
    lowered.children.extend(arguments);
    for child in node.children.iter().skip(1) {
        if child.kind != "value_arguments" {
            lowered.children.push(lower_node(child, Context::Block));
        }
    }
    lowered
}

/// `object : Base(1), Named { … }` as the anonymous class Java writes: the
/// first supertype is its type, the class_body its members.
fn object_literal(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "object_creation_expression");
    let first = node
        .first("delegation_specifiers")
        .and_then(|specifiers| specifiers.first("delegation_specifier"));
    if let Some(specifier) = first {
        let inside = specifier.walk();
        if let Some(written) = inside.iter().find(|inner| inner.kind == "user_type") {
            lowered
                .children
                .push(with_field(written_type(written), "type"));
        }
        if let Some(arguments) = inside.iter().find(|inner| inner.kind == "value_arguments") {
            lowered
                .children
                .push(with_field(argument_list(arguments), "arguments"));
        }
    }
    if let Some(class_body) = node.first("class_body") {
        lowered.children.push(body(class_body, "class_body"));
    }
    lowered
}

/// `receiver name argument`: the call `receiver.name(argument)`.
fn infix_call(node: &Syn, context: Context) -> Syn {
    let [receiver, name, argument] = node.children.as_slice() else {
        return renamed(node, "infix_expression", context);
    };
    if name.kind != "identifier" {
        return renamed(node, "infix_expression", context);
    }
    let mut arguments = spanning(
        "argument_list",
        Some("arguments"),
        argument,
        vec![lower_node(argument, Context::Block)],
    );
    arguments.text = argument.text.clone();
    let mut lowered = leaf(node, "method_invocation");
    lowered.children = vec![
        with_field(lower_node(receiver, Context::Block), "object"),
        with_field(leaf(name, "identifier"), "name"),
        arguments,
    ];
    lowered
}

/// `check<Int> { … }`: the grammar reads a call with type arguments and
/// nothing but a trailing lambda as `(check < Int) > { … }`; it is the call.
fn generic_call_with_lambda(node: &Syn) -> Option<Syn> {
    let (left, operator, right) = (
        node.child("left")?,
        node.child("operator")?,
        node.child("right")?,
    );
    if operator.kind != ">" || right.kind != "lambda_literal" || left.kind != "binary_expression" {
        return None;
    }
    let (callee, less, argument) = (
        left.child("left")?,
        left.child("operator")?,
        left.child("right")?,
    );
    if callee.kind != "identifier" || less.kind != "<" || argument.kind != "identifier" {
        return None;
    }
    let made = |kind: &str, start: Position, end: Position, children: Vec<Syn>| Syn {
        kind: kind.to_owned(),
        field: None,
        text: String::new(),
        start,
        end,
        children,
    };
    let user_type = made(
        "user_type",
        argument.start,
        argument.end,
        vec![argument.clone()],
    );
    let projection = made(
        "type_projection",
        argument.start,
        argument.end,
        vec![user_type],
    );
    let mut arguments = made(
        "type_arguments",
        less.start,
        operator.end,
        vec![less.clone(), projection, operator.clone()],
    );
    arguments.text = format!("<{}>", argument.text);
    let mut lambda = made(
        "annotated_lambda",
        right.start,
        right.end,
        vec![right.clone()],
    );
    lambda.text = right.text.clone();
    let mut invocation = made(
        "call_expression",
        node.start,
        node.end,
        vec![callee.clone(), arguments, lambda],
    );
    invocation.text = node.text.clone();
    Some(call(&invocation))
}

/// The receiver, the dot and the name of `receiver.name`.
fn navigated(node: &Syn) -> Option<(Syn, Syn, Syn)> {
    let object = node.children.first()?;
    let name = node
        .children
        .last()
        .filter(|name| name.kind == "identifier")?;
    let dot = node
        .children
        .iter()
        .find(|child| matches!(child.kind.as_str(), "." | "?." | "::"))?;
    Some((
        lower_node(object, Context::Block),
        leaf(dot, "."),
        leaf(name, "identifier"),
    ))
}

/// `receiver.name` read as a value: a field access.
fn navigation(node: &Syn) -> Syn {
    let Some((object, dot, name)) = navigated(node) else {
        return renamed(node, "navigation_expression", Context::Block);
    };
    let mut lowered = leaf(node, "field_access");
    lowered.children = vec![with_field(object, "object"), dot, with_field(name, "field")];
    lowered
}

/// `(a, b)` of a call; an argument is the value it passes.
fn argument_list(node: &Syn) -> Syn {
    let mut lowered = leaf(node, "argument_list");
    lowered.children = node
        .children
        .iter()
        .map(|child| {
            if child.kind != "value_argument" {
                return leaf(child, &child.kind);
            }
            let value = child
                .children
                .iter()
                .rev()
                .find(|inner| !is_punctuation(inner))
                .unwrap_or(child);
            let value = lower_node(value, Context::Block);
            // `name = value`: the parameter it names, then the value.
            let label = child
                .children
                .iter()
                .position(|inner| inner.kind == "=")
                .and_then(|assigned| child.children[..assigned].first())
                .filter(|label| label.kind == "identifier");
            match label {
                Some(label) if label.start != value.start => spanning(
                    "named_argument",
                    None,
                    child,
                    vec![
                        with_field(leaf(label, "identifier"), "key"),
                        with_field(value, "value"),
                    ],
                ),
                _ => value,
            }
        })
        .collect();
    lowered
}

/// A string with the names its `$name` templates read: the grammar keeps
/// the `$` and the name after it as plain text, so the name is split off
/// into an `identifier` the semantic layer can resolve.
fn string_literal(node: &Syn, context: Context) -> Syn {
    let mut lowered = leaf(node, "string_literal");
    let mut dollar_end: Option<Position> = None;
    for child in &node.children {
        let after_dollar = dollar_end == Some(child.start);
        dollar_end = None;
        if child.kind != "string_content" {
            lowered.children.push(lower_node(child, context));
            continue;
        }
        if child.text == "$" {
            dollar_end = Some(child.end);
        }
        let length = if after_dollar {
            child
                .text
                .chars()
                .take_while(|character| character.is_alphanumeric() || *character == '_')
                .count()
        } else {
            0
        };
        let first_is_name = child
            .text
            .chars()
            .next()
            .is_some_and(|first| first.is_alphabetic() || first == '_');
        if length == 0 || !first_is_name {
            lowered.children.push(lower_node(child, context));
            continue;
        }
        let name: String = child.text.chars().take(length).collect();
        let columns: u32 = name
            .chars()
            .map(|character| character.len_utf16() as u32)
            .sum();
        let mut identifier = leaf(child, "identifier");
        identifier.end = Position {
            line: child.start.line,
            column: child.start.column + columns,
        };
        identifier.text = name;
        let rest: String = child.text.chars().skip(length).collect();
        lowered.children.push(identifier.clone());
        if !rest.is_empty() {
            let mut rest_node = leaf(child, "string_content");
            rest_node.start = identifier.end;
            rest_node.text = rest;
            lowered.children.push(rest_node);
        }
    }
    lowered
}

#[cfg(test)]
mod tests {
    use super::super::GRAMMAR;
    use super::*;

    fn lowered(text: &str) -> Syn {
        lower(&GRAMMAR.snapshot(text).expect("a tree"))
    }

    fn identifiers_named<'a>(tree: &'a Syn, name: &str) -> Vec<&'a Syn> {
        tree.walk()
            .into_iter()
            .filter(|node| node.kind == "identifier" && node.text == name)
            .collect()
    }

    #[test]
    fn the_annotations_of_a_constructor_and_of_a_parameter_stay_in_the_tree() {
        let tree = lowered(
            "class Ctl @Autowired constructor(val a: A)\nfun hi(@RequestParam(\"q\") q: String, @Mark vararg r: String) {}\n",
        );
        let names: Vec<&str> = tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "annotation")
            .filter_map(|annotation| {
                annotation
                    .walk()
                    .into_iter()
                    .find(|inner| inner.kind == "type_identifier")
            })
            .map(|name| name.text.as_str())
            .collect();
        assert_eq!(names, ["Autowired", "RequestParam", "Mark"]);
    }

    #[test]
    fn a_name_in_a_simple_string_template_is_an_identifier() {
        let tree = lowered("fun f(name: String) = \"Hello $name!\"\n");
        let read = identifiers_named(&tree, "name");
        // The parameter, then the template's read of it.
        assert_eq!(read.len(), 2);
        assert_eq!((read[1].start.column, read[1].end.column), (30, 34));
    }

    #[test]
    fn a_named_argument_keeps_its_label_and_its_value() {
        let tree = lowered("fun f() { g(copies = 2) }\n");
        let named = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "named_argument")
            .expect("a named argument");
        assert_eq!(
            named.child("key").map(|key| key.text.as_str()),
            Some("copies")
        );
        assert_eq!(
            named.child("value").map(|value| value.text.as_str()),
            Some("2")
        );
    }
}
