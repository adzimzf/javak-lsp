//! The rules of [`super::rules`] that take types to know: values of a
//! type that does not fit where they go, calls and constructors no
//! overload takes, casts and `instanceof` between unrelated classes,
//! operators their operands cannot have, members used where they cannot
//! be (statically, from outside their class), hierarchies that cannot be,
//! overrides that break their method's contract, generics given the wrong
//! arguments, exceptions nothing handles or no code throws, and the null
//! and unclosed resources Eclipse warns of.
//!
//! The types are those the sources say for certain ([`Snapshot::certain`]):
//! a rule says nothing about an expression whose type it has to guess.

use super::compiler::Report;
use super::rules::{each_with_ancestors, error, in_static_method, modifiers_say, warning};
use super::{
    Bindings, FileView, Found, Snapshot, Type, imports, is_anonymous_class, is_type_declaration,
    members_of, parameters, parameters_of, path_to, substituted, type_of_node,
};
use crate::parser::{Position, Syn};

const PRIMITIVES: &[&str] = &[
    "byte", "short", "char", "int", "long", "float", "double", "boolean",
];

fn is_primitive(written: &Type) -> bool {
    written.dimensions == 0 && PRIMITIVES.contains(&written.name.as_str())
}

/// The wrapper class of a primitive type.
pub(super) fn boxed(primitive: &str) -> Option<&'static str> {
    Some(match primitive {
        "byte" => "Byte",
        "short" => "Short",
        "char" => "Character",
        "int" => "Integer",
        "long" => "Long",
        "float" => "Float",
        "double" => "Double",
        "boolean" => "Boolean",
        _ => return None,
    })
}

fn unboxed(class: &str) -> Option<&'static str> {
    PRIMITIVES
        .iter()
        .copied()
        .find(|primitive| boxed(primitive) == Some(class))
}

/// Whether a primitive widens to another (JLS 5.1.2), or is it.
fn widens(from: &str, to: &str) -> bool {
    from == to
        || match from {
            "byte" => matches!(to, "short" | "int" | "long" | "float" | "double"),
            "short" | "char" => matches!(to, "int" | "long" | "float" | "double"),
            "int" => matches!(to, "long" | "float" | "double"),
            "long" => matches!(to, "float" | "double"),
            "float" => to == "double",
            _ => false,
        }
}

fn named(name: &str) -> Type {
    Type {
        name: name.to_owned(),
        ..Type::default()
    }
}

/// A type as Eclipse writes it in a message: simple names, type arguments
/// without spaces (`Map<String,Integer>`), `null` for the null type.
fn shown(written: &Type) -> String {
    let mut out = written
        .name
        .rsplit('.')
        .next()
        .unwrap_or(&written.name)
        .to_owned();
    if !written.arguments.is_empty()
        && written
            .arguments
            .iter()
            .all(|argument| argument.name != "<>")
    {
        let arguments: Vec<String> = written
            .arguments
            .iter()
            .map(|argument| match argument.wildcard {
                Some(wildcard) => format!("{wildcard}{}", shown(argument)),
                None => shown(argument),
            })
            .collect();
        out.push_str(&format!("<{}>", arguments.join(",")));
    }
    out.push_str(&"[]".repeat(written.dimensions));
    out
}

/// Whether a type is a type variable as written: one capital letter, or a
/// name the declarations around `at` declare as one.
fn is_variable(written: &Type) -> bool {
    written.name.len() == 1 && written.name.starts_with(char::is_uppercase)
        || written.arguments.iter().any(is_variable)
        || written.name == "?"
}

/// What the type rules know of a type: its declaration and every class
/// above it, nearest first.
struct Lineage<'a> {
    /// The superclasses, the declaration itself first; complete where
    /// `complete` says so.
    classes: Vec<Found<'a>>,
    /// Every supertype found, interfaces included.
    all: Vec<Found<'a>>,
    /// Whether every class above it is known: then a class it does not
    /// list is none it extends.
    complete: bool,
}

fn same(left: &Found<'_>, right: &Found<'_>) -> bool {
    left.file.uri == right.file.uri && left.name.start == right.name.start
}

impl Snapshot {
    fn lineage<'a>(&'a self, of: Found<'a>) -> Lineage<'a> {
        let mut classes = vec![of.clone()];
        let mut complete = true;
        let mut at = of.clone();
        for _ in 0..32 {
            if at.node.kind != "class_declaration" {
                break;
            }
            let Some(superclass) = at.node.child("superclass") else {
                // Every class but Object extends Object.
                if at.name.text != "Object"
                    && let Some(object) = self.type_named("java.lang.Object", at.file)
                {
                    classes.push(object);
                }
                break;
            };
            let written = superclass
                .children
                .iter()
                .find(|child| child.kind != "extends")
                .map(type_of_node);
            match written.and_then(|written| self.of_type(&written, at.file)) {
                Some(next) if !classes.iter().any(|known| same(known, &next)) => {
                    classes.push(next.clone());
                    at = next;
                }
                Some(_) => break,
                None => {
                    complete = false;
                    break;
                }
            }
        }
        let all = self.with_supertypes(&of);
        Lineage {
            classes,
            all,
            complete,
        }
    }

    /// Whether a declaration is the class or interface `to` names, or is
    /// below it: `None` where the sources cannot tell.
    pub(super) fn is_subtype(&self, from: &Found<'_>, to: &Found<'_>) -> Option<bool> {
        if same(from, to) {
            return Some(true);
        }
        let lineage = self.lineage(from.clone());
        if lineage.all.iter().any(|above| same(above, to))
            || lineage.classes.iter().any(|above| same(above, to))
        {
            return Some(true);
        }
        if to.name.text == "Object" && to.file.library {
            return Some(true);
        }
        // A class is below another class only through its superclasses.
        if to.node.kind == "class_declaration" && lineage.complete {
            return Some(false);
        }
        // Below an interface through any supertype: all must be known.
        if to.node.kind == "interface_declaration"
            && lineage.complete
            && self.supertypes_all_known(&lineage)
        {
            return Some(false);
        }
        None
    }

    fn supertypes_all_known(&self, lineage: &Lineage<'_>) -> bool {
        lineage.all.iter().all(|above| {
            let written = written_supertypes(above.node);
            let resolved = self.supertypes(above).len();
            resolved == written
        })
    }

    /// The type an expression has, where the sources say it for certain:
    /// literals, variables, calls, creations, casts and the operators of
    /// those. `null` is the type `null`.
    pub(super) fn certain(&self, expression: &Syn, file: &FileView) -> Option<Type> {
        let key = std::ptr::from_ref(expression) as usize;
        if let Some(known) = self.certain_types.get(&key) {
            return known.clone();
        }
        let typed = self.certain_uncached(expression, file);
        self.certain_types.insert(key, typed.clone());
        typed
    }

    fn certain_uncached(&self, expression: &Syn, file: &FileView) -> Option<Type> {
        let typed = match expression.kind.as_str() {
            "null_literal" => named("null"),
            "string_literal" | "text_block" => named("String"),
            "decimal_integer_literal"
            | "hex_integer_literal"
            | "binary_integer_literal"
            | "octal_integer_literal" => named(if expression.text.ends_with(['l', 'L']) {
                "long"
            } else {
                "int"
            }),
            "decimal_floating_point_literal" | "hex_floating_point_literal" => {
                named(if expression.text.ends_with(['f', 'F']) {
                    "float"
                } else {
                    "double"
                })
            }
            "character_literal" => named("char"),
            "true" | "false" => named("boolean"),
            "parenthesized_expression" => {
                let inner = expression
                    .children
                    .iter()
                    .find(|child| !matches!(child.kind.as_str(), "(" | ")"))?;
                return self.certain(inner, file);
            }
            "cast_expression" => expression.child("type").map(type_of_node)?,
            "identifier" => {
                let found = self.name_in_scope(&expression.text, file, expression.start)?;
                if is_type_declaration(found.node) {
                    return None;
                }
                // `var` takes its initializer's type.
                if found.node.kind == "local_variable_declaration"
                    && found
                        .node
                        .child("type")
                        .is_some_and(|written| written.text == "var")
                {
                    let declarator = found.node.all("variable_declarator").find(|declarator| {
                        declarator
                            .child("name")
                            .is_some_and(|named| named.text == expression.text)
                    })?;
                    return self.certain(declarator.child("value")?, found.file);
                }
                self.type_of_declaration(&found)?
            }
            "this" => {
                let enclosing = self.enclosing(file, expression.start)?;
                if !is_type_declaration(enclosing.node) {
                    return None;
                }
                named(&enclosing.name.text)
            }
            "object_creation_expression" => {
                if expression
                    .children
                    .iter()
                    .any(|child| child.kind == "class_body")
                {
                    return None;
                }
                let created = expression.child("type")?;
                let mut written = type_of_node(created);
                if created.kind == "generic_type"
                    && created.child("type_arguments").is_some_and(|arguments| {
                        arguments
                            .children
                            .iter()
                            .all(|child| matches!(child.kind.as_str(), "<" | ">"))
                    })
                {
                    written.arguments = vec![named("<>")];
                }
                written
            }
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
                Type {
                    dimensions: element.dimensions + dimensions,
                    ..element
                }
            }
            // What a generic method returns is inferred: not certain.
            "method_invocation" => {
                let method = self.invoked(expression, file)?;
                if method.node.child("type_parameters").is_some() {
                    return None;
                }
                self.type_of_expression(expression, file)?
            }
            "field_access" | "array_access" => self.type_of_expression(expression, file)?,
            "binary_expression" => {
                let operator = expression.child("operator")?.text.as_str();
                let left = self.certain(expression.child("left")?, file)?;
                let right = self.certain(expression.child("right")?, file)?;
                match operator {
                    "==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||" => named("boolean"),
                    "+" if left.name == "String" && left.dimensions == 0
                        || right.name == "String" && right.dimensions == 0 =>
                    {
                        named("String")
                    }
                    "&" | "|" | "^"
                        if numeric_of(&left) == Some("boolean")
                            && numeric_of(&right) == Some("boolean") =>
                    {
                        named("boolean")
                    }
                    "+" | "-" | "*" | "/" | "%" | "&" | "|" | "^" => {
                        named(promoted(numeric_of(&left)?, numeric_of(&right)?)?)
                    }
                    "<<" | ">>" | ">>>" => named(promoted(numeric_of(&left)?, "int")?),
                    _ => return None,
                }
            }
            "unary_expression" => {
                let operator = expression.child("operator")?.text.as_str();
                let operand = self.certain(expression.child("operand")?, file)?;
                match operator {
                    "!" => named("boolean"),
                    "-" | "+" | "~" => named(promoted(numeric_of(&operand)?, "int")?),
                    _ => return None,
                }
            }
            "instanceof_expression" => named("boolean"),
            _ => return None,
        };
        (!is_variable(&typed) && typed.name != "var").then_some(typed)
    }

    /// Whether a value of type `from` may be assigned where `to` is wanted
    /// (JLS 5.2, without the constants' narrowing): `None` where the
    /// sources cannot tell.
    pub(super) fn fits(&self, from: &Type, to: &Type, file: &FileView) -> Option<bool> {
        self.fits_between(from, to, file, file)
    }

    /// The same, where `to` is written in another file than `from`: a
    /// parameter's `Node` is the type its own file's imports say, not the
    /// caller's.
    pub(super) fn fits_between(
        &self,
        from: &Type,
        to: &Type,
        file: &FileView,
        to_file: &FileView,
    ) -> Option<bool> {
        if is_variable(to) || is_variable(from) || to.wildcard.is_some() {
            return None;
        }
        if from.name == "null" {
            return Some(!is_primitive(to));
        }
        match (is_primitive(from), is_primitive(to)) {
            (true, true) => return Some(widens(&from.name, &to.name)),
            (true, false) => {
                if to.dimensions > 0 {
                    return Some(false);
                }
                // Boxed, then as the wrapper class.
                let wrapper = named(boxed(&from.name)?);
                return self.fits_between(&wrapper, to, file, to_file);
            }
            (false, true) => {
                if from.dimensions > 0 {
                    return Some(false);
                }
                return match unboxed(from.name.rsplit('.').next().unwrap_or(&from.name)) {
                    Some(primitive) => Some(widens(primitive, &to.name)),
                    None => {
                        // A class the sources know is no number.
                        let known = self.of_type(from, file)?;
                        (known.node.kind == "class_declaration"
                            || known.node.kind == "enum_declaration")
                            .then_some(false)
                    }
                };
            }
            (false, false) => {}
        }
        let to_simple = to.name.rsplit('.').next().unwrap_or(&to.name);
        if from.dimensions > 0 || to.dimensions > 0 {
            if to.dimensions == 0 {
                return Some(matches!(to_simple, "Object" | "Cloneable" | "Serializable"));
            }
            if from.dimensions == 0 {
                return Some(false);
            }
            let element = |written: &Type, dimensions: usize| Type {
                dimensions,
                ..written.clone()
            };
            if from.dimensions == to.dimensions {
                let (from_element, to_element) = (element(from, 0), element(to, 0));
                if is_primitive(&from_element) || is_primitive(&to_element) {
                    return Some(from_element.name == to_element.name);
                }
                return self.fits_between(&from_element, &to_element, file, to_file);
            }
            return Some(
                from.dimensions > to.dimensions
                    && matches!(to_simple, "Object" | "Cloneable" | "Serializable"),
            );
        }
        if to_simple == "Object" {
            return Some(true);
        }
        // The same name written in two files is taken for the same type:
        // a type read from another file is resolved here again.
        if from.name.rsplit('.').next() == Some(to_simple)
            && (from.arguments.is_empty() || to.arguments.is_empty() || shown(from) == shown(to))
        {
            return Some(true);
        }
        let from_declaration = self.of_type(from, file)?;
        let to_declaration = self.of_type(to, to_file)?;
        let subtype = self.is_subtype(&from_declaration, &to_declaration)?;
        if !subtype {
            return Some(false);
        }
        // The same generic type given other concrete arguments.
        if same(&from_declaration, &to_declaration)
            && !from.arguments.is_empty()
            && !to.arguments.is_empty()
        {
            let diamond = from
                .arguments
                .iter()
                .chain(&to.arguments)
                .any(|argument| argument.name == "<>");
            let wild = from
                .arguments
                .iter()
                .chain(&to.arguments)
                .any(|argument| argument.wildcard.is_some() || is_variable(argument));
            if diamond || wild || from.arguments.len() != to.arguments.len() {
                return Some(true);
            }
            return Some(
                from.arguments
                    .iter()
                    .zip(&to.arguments)
                    .all(|(left, right)| shown(left) == shown(right)),
            );
        }
        Some(true)
    }
}

fn numeric_of(written: &Type) -> Option<&str> {
    if written.dimensions > 0 {
        return None;
    }
    if PRIMITIVES.contains(&written.name.as_str()) {
        return PRIMITIVES
            .iter()
            .copied()
            .find(|primitive| *primitive == written.name);
    }
    unboxed(written.name.rsplit('.').next().unwrap_or(&written.name))
}

/// Binary numeric promotion (JLS 5.6).
fn promoted(left: &str, right: &str) -> Option<&'static str> {
    if left == "boolean" || right == "boolean" {
        return None;
    }
    Some(if left == "double" || right == "double" {
        "double"
    } else if left == "float" || right == "float" {
        "float"
    } else if left == "long" || right == "long" {
        "long"
    } else {
        "int"
    })
}

/// How many supertypes a declaration writes.
fn written_supertypes(declaration: &Syn) -> usize {
    declaration
        .children
        .iter()
        .filter(|child| {
            matches!(
                child.kind.as_str(),
                "superclass" | "super_interfaces" | "extends_interfaces"
            )
        })
        .map(|list| {
            if list.kind == "superclass" {
                1
            } else {
                list.walk()
                    .into_iter()
                    .filter(|node| node.kind == "type_list")
                    .flat_map(|types| types.children.iter())
                    .filter(|child| child.kind != ",")
                    .count()
            }
        })
        .sum()
}

fn arguments_of(arguments: &Syn) -> Vec<&Syn> {
    arguments
        .children
        .iter()
        .filter(|child| {
            !matches!(child.kind.as_str(), "(" | ")" | ",") && !child.kind.ends_with("comment")
        })
        .collect()
}

/// The visibility of a member, as a rank: private, package, protected,
/// public. An interface's members are public.
fn visibility(member: &Syn, in_interface: bool) -> u8 {
    if modifiers_say(member, "public") || in_interface && !modifiers_say(member, "private") {
        3
    } else if modifiers_say(member, "protected") {
        2
    } else if modifiers_say(member, "private") {
        0
    } else {
        1
    }
}

/// Whether a node is part of the arguments of `this(…)` or `super(…)` at
/// the head of a constructor: before the instance exists.
fn in_constructor_call(ancestors: &[&Syn]) -> bool {
    for node in ancestors.iter().rev() {
        match node.kind.as_str() {
            "explicit_constructor_invocation" => return true,
            "lambda_expression"
            | "constructor_declaration"
            | "method_declaration"
            | "class_body" => {
                return false;
            }
            _ => {}
        }
    }
    false
}

/// The outermost type a node is declared in.
fn top_level(file: &FileView, at: Position) -> Option<&Syn> {
    path_to(&file.tree, at)
        .into_iter()
        .find(|node| is_type_declaration(node))
}

/// What an argument is as a call's message shows it.
enum Given {
    Typed(Type),
    Lambda(usize, String),
    Reference(String),
}

/// Whether a parameter type takes an argument: `None` where it cannot
/// tell. `boxing` allows boxing and unboxing (the second phase).
type Fit = Option<bool>;

impl Snapshot {
    /// Every rule of the module, for the file.
    pub(super) fn type_rules(&self, file: &FileView) -> Vec<Report> {
        let mut reports = Vec::new();
        each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
            self.modern_rules(file, node, ancestors, &mut reports);
            match node.kind.as_str() {
                "method_invocation" => {
                    reports.extend(self.call_rules(file, node, ancestors));
                    reports.extend(self.unhandled(file, node, ancestors));
                }
                "object_creation_expression" => {
                    reports.extend(self.creation_rules(file, node));
                    reports.extend(self.unhandled(file, node, ancestors));
                }
                "explicit_constructor_invocation" => reports.extend(self.chained_rules(file, node)),
                "local_variable_declaration" | "field_declaration" => {
                    reports.extend(self.initializer_rules(file, node))
                }
                "assignment_expression" => reports.extend(self.assignment_rules(file, node)),
                "return_statement" => reports.extend(self.return_rules(file, node, ancestors)),
                "if_statement" | "while_statement" | "do_statement" => {
                    reports.extend(self.condition_rules(file, node))
                }
                "array_access" => reports.extend(self.index_rules(file, node)),
                "cast_expression" => reports.extend(self.cast_rules(file, node)),
                "instanceof_expression" => reports.extend(self.instanceof_rules(file, node)),
                "binary_expression" => reports.extend(self.operator_rules(file, node)),
                "field_access" => reports.extend(self.field_rules(file, node)),
                "identifier" => reports.extend(self.static_field_rules(file, node, ancestors)),
                "class_declaration" => reports.extend(self.class_rules(file, node)),
                "method_declaration" => {
                    reports.extend(self.override_rules(file, node));
                    reports.extend(self.missing_override(file, node, ancestors));
                }
                "update_expression" => reports.extend(self.update_rules(file, node)),
                "try_with_resources_statement" => {
                    reports.extend(self.resource_rules(file, node, ancestors))
                }
                "generic_type" => reports.extend(self.generic_rules(file, node)),
                "type_identifier" => {
                    reports.extend(self.type_name_rules(file, node, ancestors));
                    reports.extend(self.deprecated_type_rules(file, node, ancestors));
                }
                "throw_statement" => reports.extend(self.unhandled(file, node, ancestors)),
                "try_statement" => reports.extend(self.catch_rules(file, node)),
                "switch_expression" => {
                    reports.extend(self.switch_expression_rules(file, node, ancestors));
                    reports.extend(self.switch_label_rules(file, node));
                }
                "import_declaration" => {
                    reports.extend(self.import_rules(file, node));
                    reports.extend(self.deprecated_import_rules(file, node));
                }
                _ => {}
            }
        });
        reports.extend(self.null_and_resource_rules(file));
        reports
    }

    /// The type a method's parameter wants, with what the receiver binds.
    fn parameter_type(&self, method: &Found<'_>, parameter: &Syn) -> Option<Type> {
        let written = parameter.child("type").or_else(|| {
            parameter.children.iter().find(|child| {
                child.kind.ends_with("_type")
                    || child.kind == "type_identifier"
                    || child.kind == "generic_type"
            })
        })?;
        Some(substituted(type_of_node(written), &method.bindings))
    }

    /// How an argument is given.
    fn given(&self, argument: &Syn, file: &FileView) -> Option<Given> {
        match argument.kind.as_str() {
            "lambda_expression" => {
                let parameters = argument.child("parameters")?;
                let names: Vec<String> = match parameters.kind.as_str() {
                    "identifier" => vec![parameters.text.clone()],
                    "inferred_parameters" | "formal_parameters" => parameters
                        .children
                        .iter()
                        .filter(|child| {
                            matches!(child.kind.as_str(), "identifier" | "formal_parameter")
                        })
                        .map(|child| {
                            child
                                .child("name")
                                .map_or_else(|| child.text.clone(), |name| name.text.clone())
                        })
                        .collect(),
                    _ => return None,
                };
                if parameters.kind == "formal_parameters" {
                    return None;
                }
                let shown = names
                    .iter()
                    .map(|name| format!("<no type> {name}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                Some(Given::Lambda(names.len(), format!("({shown}) -> {{}}")))
            }
            "method_reference" => {
                Some(Given::Reference(argument.text.split_whitespace().collect()))
            }
            _ => Some(Given::Typed(self.certain(argument, file)?)),
        }
    }

    /// The functional interface a type is and its one abstract method.
    fn functional<'a>(
        &'a self,
        written: &Type,
        file: &'a FileView,
    ) -> Option<(Found<'a>, Found<'a>)> {
        let interface = self.of_type(written, file)?;
        if interface.node.kind != "interface_declaration" {
            return None;
        }
        let abstract_methods: Vec<(&Syn, &Syn)> = members_of(interface.node)
            .into_iter()
            .filter(|(member, _)| {
                member.kind == "method_declaration"
                    && member.child("body").is_none()
                    && !member.first("modifiers").is_some_and(|modifiers| {
                        modifiers
                            .text
                            .split_whitespace()
                            .any(|word| matches!(word, "static" | "default" | "private"))
                    })
            })
            .collect();
        let [(method, name)] = abstract_methods[..] else {
            return None;
        };
        let bindings = interface.bindings.clone();
        Some((
            interface.clone(),
            Found {
                file: interface.file,
                node: method,
                name,
                bindings,
            },
        ))
    }

    /// Whether a method takes the arguments given: `strict` without
    /// boxing (the first phase), else with it; varargs where `spread`.
    fn applicable(
        &self,
        method: &Found<'_>,
        given: &[Given],
        file: &FileView,
        boxing: bool,
        spread: bool,
    ) -> Fit {
        let declared = parameters_of(method.node);
        let variable_arity = declared
            .last()
            .is_some_and(|last| last.kind == "spread_parameter");
        if spread && !variable_arity {
            return Some(false);
        }
        let fixed = if spread {
            declared.len() - 1
        } else {
            declared.len()
        };
        if spread && given.len() < fixed || !spread && given.len() != declared.len() {
            return Some(false);
        }
        let type_parameters = type_parameter_bounds(method.node);
        let mut unsure = false;
        for (index, argument) in given.iter().enumerate() {
            let parameter = declared[index.min(declared.len() - 1)];
            let mut wanted = self.parameter_type(method, parameter)?;
            if spread && index >= fixed {
                wanted.dimensions = wanted.dimensions.saturating_sub(1);
            } else if parameter.kind == "spread_parameter" {
                wanted.dimensions += 1;
            }
            let fit = match argument {
                Given::Typed(given) => {
                    // A type variable of the method takes what fits its bound.
                    let wanted = match type_parameters
                        .iter()
                        .find(|(name, _)| *name == wanted.name && wanted.dimensions == 0)
                    {
                        Some((_, bound)) => bound.clone().unwrap_or_else(|| named("Object")),
                        None => wanted,
                    };
                    if !boxing
                        && is_primitive(given) != is_primitive(&wanted)
                        && given.name != "null"
                    {
                        Some(false)
                    } else {
                        self.fits_between(given, &wanted, file, method.file)
                    }
                }
                Given::Lambda(count, _) => match self.functional(&wanted, file) {
                    Some((_, method)) => Some(parameters_of(method.node).len() == *count),
                    None => self
                        .of_type(&wanted, file)
                        .is_some_and(|found| found.node.kind == "class_declaration")
                        .then_some(false),
                },
                Given::Reference(_) => None,
            };
            match fit {
                Some(true) => {}
                Some(false) => return Some(false),
                None => unsure = true,
            }
        }
        if unsure { None } else { Some(true) }
    }

    /// Whether some of the candidates take the arguments, phase by phase as
    /// JLS 15.12.2 picks: `Ok` with the applicable ones of the first
    /// phase any are, `Err(())` where it cannot tell.
    fn applicable_ones<'a>(
        &self,
        candidates: &[Found<'a>],
        given: &[Given],
        file: &FileView,
    ) -> Result<Vec<Found<'a>>, ()> {
        for (boxing, spread) in [(false, false), (true, false), (true, true)] {
            let mut found = Vec::new();
            for candidate in candidates {
                match self.applicable(candidate, given, file, boxing, spread) {
                    Some(true) => found.push(candidate.clone()),
                    Some(false) => {}
                    None => return Err(()),
                }
            }
            if !found.is_empty() {
                return Ok(found);
            }
        }
        Ok(Vec::new())
    }

    /// Whether `left` is more specific than `right` (JLS 15.12.2.5): each
    /// of its parameter types fits the other's.
    fn more_specific(&self, left: &Found<'_>, right: &Found<'_>, file: &FileView) -> Option<bool> {
        let (left_parameters, right_parameters) =
            (parameters_of(left.node), parameters_of(right.node));
        if left_parameters.len() != right_parameters.len() {
            return None;
        }
        for (mine, theirs) in left_parameters.iter().zip(&right_parameters) {
            let (mine, theirs) = (
                self.parameter_type(left, mine)?,
                self.parameter_type(right, theirs)?,
            );
            if !self.fits(&mine, &theirs, file)? {
                return Some(false);
            }
        }
        Some(true)
    }

    /// What a method's parameters are as a message writes them.
    fn declared_parameters(method: &Found<'_>) -> String {
        parameters(method.node, &Bindings::new())
            .into_iter()
            .map(|parameter| {
                let written = crate::feature::signature::jdt_written(&parameter.written);
                if parameter.spread {
                    format!("{written}...")
                } else {
                    written
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn given_shown(given: &[Given]) -> String {
        given
            .iter()
            .map(|argument| match argument {
                Given::Typed(written) => shown(written),
                Given::Lambda(_, shown) | Given::Reference(shown) => shown.clone(),
            })
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// The methods a call may mean, the type the message names and whether
    /// the receiver is a value (not a type): where the candidates are all
    /// there are.
    fn call_candidates<'a>(
        &'a self,
        file: &'a FileView,
        call: &'a Syn,
    ) -> Option<(Vec<Found<'a>>, Found<'a>, bool)> {
        let name = call.child("name")?;
        let (owner, through_value) = match call.child("object") {
            None => {
                let static_import = imports(file).iter().any(|import| {
                    import.is_static && (import.wildcard || import.last_segment() == name.text)
                });
                if static_import {
                    return None;
                }
                // The innermost class declaring a method of the name.
                let path = path_to(&file.tree, call.start);
                let mut owner = None;
                for node in path.iter().rev() {
                    if is_anonymous_class(node) {
                        return None;
                    }
                    if is_type_declaration(node) {
                        let found = self.declared_type_of(file, node)?;
                        if !self.members_called(&found, &name.text).is_empty() {
                            owner = Some(found);
                            break;
                        }
                    }
                }
                (owner?, false)
            }
            Some(object) if object.kind == "this" => (
                self.enclosing(file, call.start)
                    .filter(|found| is_type_declaration(found.node))?,
                false,
            ),
            Some(object) if object.kind == "super" => return None,
            Some(object) => {
                let names_a_type = object.kind == "identifier"
                    && self
                        .name_in_scope(&object.text, file, object.start)
                        .is_none_or(|found| is_type_declaration(found.node))
                    || matches!(object.kind.as_str(), "field_access" | "scoped_identifier")
                        && self
                            .type_named(&collapse(&object.text), file)
                            .is_some_and(|found| is_type_declaration(found.node));
                if names_a_type {
                    (
                        self.type_named(&collapse(&object.text), file)
                            .filter(|found| is_type_declaration(found.node))?,
                        false,
                    )
                } else {
                    let receiver = self.certain(object, file)?;
                    if is_primitive(&receiver) || receiver.dimensions > 0 {
                        return None;
                    }
                    (self.of_type(&receiver, file)?, true)
                }
            }
        };
        // A Kotlin class's functions are Java's methods as they compile:
        // [`super::checks`] reads those.
        if owner.file.language != crate::language::Language::Java
            || !matches!(
                owner.node.kind.as_str(),
                "class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
            )
        {
            return None;
        }
        let lineage = self.lineage(owner.clone());
        if !lineage.complete && !owner.file.library {
            return None;
        }
        let candidates: Vec<Found<'a>> = self
            .members_called(&owner, &name.text)
            .into_iter()
            .filter(|candidate| candidate.node.kind == "method_declaration")
            .collect();
        Some((candidates, owner, through_value))
    }

    fn declared_type_of<'a>(&'a self, file: &'a FileView, node: &'a Syn) -> Option<Found<'a>> {
        Some(Found {
            file,
            node,
            name: node.child("name")?,
            bindings: Bindings::new(),
        })
    }

    /// A call: no overload takes its arguments, or two do alike; a method
    /// called on a primitive; one used where it cannot be.
    fn call_rules(&self, file: &FileView, call: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(name) = call.child("name") else {
            return reports;
        };
        let Some(arguments) = call.child("arguments") else {
            return reports;
        };
        // `n.toString()` of an `int n`.
        if let Some(object) = call.child("object")
            && let Some(receiver) = self.certain(object, file)
            && is_primitive(&receiver)
        {
            let given: Option<Vec<String>> = arguments_of(arguments)
                .into_iter()
                .map(|argument| self.certain(argument, file).map(|written| shown(&written)))
                .collect();
            if let Some(given) = given {
                reports.push(error(
                    call.start,
                    call.end,
                    format!(
                        "Cannot invoke {}({}) on the primitive type {}",
                        name.text,
                        given.join(", "),
                        receiver.name
                    ),
                ));
            }
            return reports;
        }
        if super::checks::OBJECT_METHOD_NAMES.contains(&name.text.as_str()) {
            return reports;
        }
        let Some((candidates, owner, through_value)) = self.call_candidates(file, call) else {
            return reports;
        };
        let Some(first) = candidates.first() else {
            return reports;
        };
        // Visibility, and the static rules, of the method called.
        let chosen = self.invoked(call, file);
        if let Some(chosen) = &chosen
            && chosen.node.kind == "method_declaration"
        {
            let private_elsewhere = modifiers_say(chosen.node, "private")
                && (chosen.file.uri != file.uri
                    || top_level(chosen.file, chosen.node.start).map(|node| node.start)
                        != top_level(file, call.start).map(|node| node.start));
            if private_elsewhere {
                let owner_name = self
                    .owning_type(chosen)
                    .map_or_else(|| owner.name.text.clone(), |owner| owner.name.text.clone());
                reports.push(error(
                    name.start,
                    name.end,
                    format!(
                        "The method {}({}) from the type {owner_name} is not visible",
                        name.text,
                        Self::declared_parameters(chosen)
                    ),
                ));
                return reports;
            }
            let is_static = modifiers_say(chosen.node, "static");
            if is_static && through_value {
                let owner_name = self
                    .owning_type(chosen)
                    .map_or_else(|| owner.name.text.clone(), |owner| owner.name.text.clone());
                reports.push(warning(
                    call.start,
                    call.end,
                    format!("The static method {}({}) from the type {owner_name} should be accessed in a static way", name.text, Self::declared_parameters(chosen)),
                ));
            }
            if !is_static
                && call.child("object").is_none()
                && in_static_method(ancestors)
                && self.owning_type(chosen).is_some_and(|owner| {
                    path_to(&file.tree, call.start)
                        .iter()
                        .any(|node| std::ptr::eq(*node, owner.node))
                })
            {
                let owner_name = owner.name.text.clone();
                reports.push(error(
                    name.start,
                    name.end,
                    format!("Cannot make a static reference to the non-static method {}({}) from the type {owner_name}", name.text, Self::declared_parameters(chosen)),
                ));
                return reports;
            }
        }
        let Some(given) = arguments_of(arguments)
            .into_iter()
            .map(|argument| self.given(argument, file))
            .collect::<Option<Vec<Given>>>()
        else {
            return reports;
        };
        // A method reference fits where its method takes the interface's
        // parameters.
        if let Some(reports_of_references) =
            self.reference_arguments(file, call, &candidates, &given)
        {
            reports.extend(reports_of_references);
            return reports;
        }
        let Ok(applicable) = self.applicable_ones(&candidates, &given, file) else {
            return reports;
        };
        let owner_name = self
            .owning_type(first)
            .map_or_else(|| owner.name.text.clone(), |owner| owner.name.text.clone());
        if applicable.is_empty() {
            // The overload of as many parameters, else the first.
            let shown_method = candidates
                .iter()
                .find(|candidate| parameters_of(candidate.node).len() == given.len())
                .unwrap_or(first);
            reports.push(error(
                name.start,
                name.end,
                format!(
                    "The method {}({}) in the type {owner_name} is not applicable for the arguments ({})",
                    name.text,
                    Self::declared_parameters(shown_method),
                    Self::given_shown(&given)
                ),
            ));
            // A lambda of the wrong shape says so where it is written.
            for (argument, given) in arguments_of(arguments).into_iter().zip(&given) {
                if let Given::Lambda(count, _) = given
                    && let [method] = &candidates[..]
                    && let Some(parameter) = parameters_of(method.node).get(
                        arguments_of(arguments)
                            .iter()
                            .position(|other| std::ptr::eq(*other, argument))
                            .unwrap_or(0),
                    )
                    && let Some(wanted) = self.parameter_type(method, parameter)
                    && let Some((_, functional)) = self.functional(&wanted, file)
                    && parameters_of(functional.node).len() != *count
                {
                    let bound = self
                        .of_type(&wanted, file)
                        .map(|found| found.bindings)
                        .unwrap_or_default();
                    let shown_parameters: Vec<String> = parameters(functional.node, &bound)
                        .into_iter()
                        .map(|parameter| crate::feature::signature::jdt_written(&parameter.written))
                        .collect();
                    reports.push(error(
                        argument.start,
                        argument.end,
                        format!("Lambda expression's signature does not match the signature of the functional interface method {}({})", functional.name.text, shown_parameters.join(", ")),
                    ));
                }
            }
        } else if applicable.len() > 1 {
            let mut most: Vec<&Found<'_>> = Vec::new();
            for candidate in &applicable {
                let beats_all = applicable
                    .iter()
                    .filter(|other| !std::ptr::eq(other.node, candidate.node))
                    .all(|other| self.more_specific(candidate, other, file) == Some(true));
                if beats_all {
                    most.push(candidate);
                }
            }
            let all_known = applicable.iter().all(|left| {
                applicable.iter().all(|right| {
                    std::ptr::eq(left.node, right.node)
                        || self.more_specific(left, right, file).is_some()
                })
            });
            // Overrides of one method are one method.
            let distinct = applicable.iter().all(|left| {
                applicable
                    .iter()
                    .filter(|right| self.parameter_types(left) == self.parameter_types(right))
                    .count()
                    == 1
            });
            if most.is_empty() && all_known && distinct {
                reports.push(error(
                    name.start,
                    name.end,
                    format!(
                        "The method {}({}) is ambiguous for the type {owner_name}",
                        name.text,
                        Self::declared_parameters(&applicable[0])
                    ),
                ));
            }
        }
        reports
    }

    /// `apply(Main::length)` where the method a reference names takes
    /// none of the interface's parameters: `None` where the call has no
    /// method reference to read.
    fn reference_arguments(
        &self,
        file: &FileView,
        call: &Syn,
        candidates: &[Found<'_>],
        given: &[Given],
    ) -> Option<Vec<Report>> {
        let arguments = arguments_of(call.child("arguments")?);
        let (index, Given::Reference(written)) = given
            .iter()
            .enumerate()
            .find(|(_, argument)| matches!(argument, Given::Reference(_)))?
        else {
            return None;
        };
        let [method] = candidates else {
            return Some(Vec::new());
        };
        let parameter = *parameters_of(method.node).get(index)?;
        let wanted = self.parameter_type(method, parameter)?;
        let interface = self.of_type(&wanted, file)?;
        let (_, functional) = self.functional(&wanted, file)?;
        let bound = Found {
            bindings: interface.bindings.clone(),
            ..functional.clone()
        };
        let wants: Vec<Type> = parameters_of(functional.node)
            .into_iter()
            .map(|parameter| self.parameter_type(&bound, parameter))
            .collect::<Option<Vec<Type>>>()?;
        let reference = arguments[index];
        let (Some(owner_name), Some(member)) =
            (reference.children.first(), reference.children.last())
        else {
            return Some(Vec::new());
        };
        let owner = self.type_named(&owner_name.text, file)?;
        let named_methods: Vec<Found<'_>> = self
            .members_called(&owner, &member.text)
            .into_iter()
            .filter(|found| found.node.kind == "method_declaration")
            .collect();
        if named_methods.is_empty() {
            return Some(Vec::new());
        }
        if wants
            .iter()
            .any(|wanted| is_variable(wanted) || wanted.wildcard.is_some())
        {
            return Some(Vec::new());
        }
        let wanted_given: Vec<Given> = wants.iter().cloned().map(Given::Typed).collect();
        let Ok(fitting) = self.applicable_ones(&named_methods, &wanted_given, file) else {
            return Some(Vec::new());
        };
        if !fitting.is_empty() {
            return Some(Vec::new());
        }
        // `String::trim`: an instance method takes the first parameter as
        // its receiver.
        if !wants.is_empty() {
            let rest: Vec<Given> = wants[1..].iter().cloned().map(Given::Typed).collect();
            let instance: Vec<Found<'_>> = named_methods
                .iter()
                .filter(|method| !modifiers_say(method.node, "static"))
                .cloned()
                .collect();
            match self.applicable_ones(&instance, &rest, file) {
                Ok(fitting) if fitting.is_empty() => {}
                _ => return Some(Vec::new()),
            }
        }
        let name = call.child("name")?;
        let owner_shown = self
            .owning_type(method)
            .map_or_else(String::new, |owner| owner.name.text.clone());
        let wanted_shown: Vec<String> = wants.iter().map(shown).collect();
        Some(vec![
            error(
                name.start,
                name.end,
                format!(
                    "The method {}({}) in the type {owner_shown} is not applicable for the arguments ({written})",
                    name.text,
                    Self::declared_parameters(method)
                ),
            ),
            error(
                reference.start,
                reference.end,
                format!(
                    "The type {} does not define {}({}) that is applicable here",
                    owner.name.text,
                    member.text,
                    wanted_shown.join(", ")
                ),
            ),
        ])
    }

    /// `new X(…)`: a type that cannot be created, a constructor no
    /// overload is, one not visible here.
    fn creation_rules(&self, file: &FileView, creation: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(created) = creation.child("type") else {
            return reports;
        };
        let anonymous = creation
            .children
            .iter()
            .any(|child| child.kind == "class_body");
        let Some(declaration) = self
            .of_type(&type_of_node(created), file)
            .filter(|found| found.file.language == crate::language::Language::Java)
        else {
            return reports;
        };
        let type_node = if created.kind == "generic_type" {
            created.children.first().unwrap_or(created)
        } else {
            created
        };
        let cannot = match declaration.node.kind.as_str() {
            "interface_declaration" | "annotation_type_declaration" => !anonymous,
            "enum_declaration" => true,
            "class_declaration" => modifiers_say(declaration.node, "abstract") && !anonymous,
            _ => false,
        };
        if cannot {
            reports.push(error(
                type_node.start,
                type_node.end,
                format!("Cannot instantiate the type {}", declaration.name.text),
            ));
            return reports;
        }
        if declaration.node.kind != "class_declaration" || anonymous {
            return reports;
        }
        let Some(arguments) = creation.child("arguments") else {
            return reports;
        };
        reports.extend(self.constructor_call(
            file,
            &declaration,
            arguments,
            creation.start,
            creation.end,
        ));
        reports.extend(self.deprecated_constructor(file, creation));
        reports
    }

    /// A call of a library constructor that says `@Deprecated(since = ..)`.
    fn deprecated_constructor(&self, file: &FileView, creation: &Syn) -> Vec<Report> {
        let Some(created) = creation.child("type") else {
            return Vec::new();
        };
        if creation
            .children
            .iter()
            .any(|child| child.kind == "class_body")
        {
            return Vec::new();
        }
        let type_node = if created.kind == "generic_type" {
            created.children.first().unwrap_or(created)
        } else {
            created
        };
        let Some(constructor) = self
            .created(creation, file)
            .filter(|found| found.node.kind == "constructor_declaration")
        else {
            return Vec::new();
        };
        let since = if constructor.file.library {
            let Some(since) = deprecated_since(constructor.node) else {
                return Vec::new();
            };
            Some(since)
        } else {
            // A constructor of the project: warned of from another file and
            // outside anything deprecated itself (no version: Eclipse names
            // one only for a library's).
            if constructor.file.uri == file.uri
                || !super::tokens::is_deprecated(constructor.file, constructor.node)
                || deprecated_since(constructor.node).is_some()
                || modifiers_text_has_removal(constructor.node)
                || path_to(&file.tree, creation.start).iter().any(|around| {
                    matches!(
                        around.kind.as_str(),
                        "class_declaration"
                            | "interface_declaration"
                            | "enum_declaration"
                            | "record_declaration"
                            | "method_declaration"
                            | "constructor_declaration"
                            | "field_declaration"
                    ) && super::tokens::is_deprecated(file, around)
                })
            {
                return Vec::new();
            }
            None
        };
        // A call in the arguments that does not resolve (an undefined method)
        // leaves the constructor unresolved too: Eclipse then says no more.
        if creation.child("arguments").is_some_and(|arguments| {
            arguments
                .walk()
                .into_iter()
                .any(|node| node.kind == "method_invocation" && self.invoked(node, file).is_none())
        }) {
            return Vec::new();
        }
        if self.overloads_throw_differently(&constructor, creation) {
            return Vec::new();
        }
        let parameters = constructor
            .node
            .child("parameters")
            .map(|list| {
                list.children
                    .iter()
                    .filter(|child| child.kind.ends_with("parameter"))
                    .filter_map(|parameter| {
                        parameter.child("type").map(|kind| collapse(&kind.text))
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default();
        let version = since
            .map(|since| format!(" since version {since}"))
            .unwrap_or_default();
        vec![warning(
            type_node.start,
            type_node.end,
            format!(
                "The constructor {}({parameters}) is deprecated{version}",
                constructor.name.text
            ),
        )]
    }

    /// What Eclipse still says of a file the parser had to recover in:
    /// the deprecations, which hold wherever the error is.
    pub fn deprecation_reports(&self, file: &FileView) -> Vec<Report> {
        let mut reports = Vec::new();
        each_with_ancestors(&file.tree, &mut Vec::new(), &mut |node, ancestors| {
            if ancestors.iter().any(|around| around.kind == "ERROR") || node.kind == "ERROR" {
                return;
            }
            match node.kind.as_str() {
                "object_creation_expression" => {
                    reports.extend(self.deprecated_constructor(file, node));
                    reports.extend(self.wrapper_argument_leaks(file, node));
                }
                "type_identifier" => {
                    reports.extend(self.deprecated_type_rules(file, node, ancestors));
                    // A raw type is warned of wherever the parser recovered.
                    reports.extend(
                        self.type_name_rules(file, node, ancestors)
                            .into_iter()
                            .filter(|report| report.finding.message.contains(" is a raw type.")),
                    );
                }
                "import_declaration" => reports.extend(self.deprecated_import_rules(file, node)),
                _ => {}
            }
        });
        reports
    }

    /// The constructors of a class a call with `arguments` may mean: none
    /// takes them, or the one that does is not visible.
    fn constructor_call(
        &self,
        file: &FileView,
        class: &Found<'_>,
        arguments: &Syn,
        start: Position,
        end: Position,
    ) -> Vec<Report> {
        let mut reports = Vec::new();
        let declared: Vec<Found<'_>> = members_of(class.node)
            .into_iter()
            .filter(|(member, _)| member.kind == "constructor_declaration")
            .map(|(member, named)| Found {
                file: class.file,
                node: member,
                name: named,
                bindings: class.bindings.clone(),
            })
            .collect();
        let Some(given) = arguments_of(arguments)
            .into_iter()
            .map(|argument| self.given(argument, file))
            .collect::<Option<Vec<Given>>>()
        else {
            return reports;
        };
        let undefined = || {
            error(
                start,
                end,
                format!(
                    "The constructor {}({}) is undefined",
                    class.name.text,
                    Self::given_shown(&given)
                ),
            )
        };
        if declared.is_empty() {
            if !given.is_empty() {
                reports.push(undefined());
            }
            return reports;
        }
        let Ok(applicable) = self.applicable_ones(&declared, &given, file) else {
            return reports;
        };
        let Some(chosen) = applicable.first() else {
            reports.push(undefined());
            return reports;
        };
        let elsewhere = top_level(chosen.file, chosen.node.start).map(|node| node.start)
            != top_level(file, start).map(|node| node.start)
            || chosen.file.uri != file.uri;
        if applicable.len() == 1 && modifiers_say(chosen.node, "private") && elsewhere {
            reports.push(error(
                start,
                end,
                format!(
                    "The constructor {}({}) is not visible",
                    class.name.text,
                    Self::declared_parameters(chosen)
                ),
            ));
        }
        reports
    }

    /// `super(…)` and `this(…)` no constructor of theirs takes.
    fn chained_rules(&self, file: &FileView, invocation: &Syn) -> Vec<Report> {
        let Some(enclosing) = self.enclosing(file, invocation.start) else {
            return Vec::new();
        };
        let Some(constructor) = invocation.child("constructor") else {
            return Vec::new();
        };
        let class = if constructor.kind == "super" {
            let Some(superclass) = self
                .supertypes(&enclosing)
                .into_iter()
                .find(|found| found.node.kind == "class_declaration")
            else {
                return Vec::new();
            };
            superclass
        } else {
            enclosing
        };
        if class.file.library || class.file.language != crate::language::Language::Java {
            return Vec::new();
        }
        let Some(arguments) = invocation.child("arguments") else {
            return Vec::new();
        };
        self.constructor_call(file, &class, arguments, invocation.start, invocation.end)
    }

    /// The reports of a value that does not fit where it goes.
    fn mismatch(&self, file: &FileView, value: &Syn, wanted: &Type) -> Option<Report> {
        if matches!(
            value.kind.as_str(),
            "lambda_expression" | "method_reference"
        ) {
            let class = self
                .of_type(wanted, file)
                .is_some_and(|found| found.node.kind == "class_declaration")
                || wanted.name == "Object";
            return (class && wanted.dimensions == 0).then(|| {
                error(
                    value.start,
                    value.end,
                    "The target type of this expression must be a functional interface".to_owned(),
                )
            });
        }
        if matches!(value.kind.as_str(), "array_initializer") {
            return None;
        }
        let given = self.certain(value, file)?;
        if given.name == "void" && given.dimensions == 0 {
            return Some(error(
                value.start,
                value.end,
                format!(
                    "Type mismatch: cannot convert from void to {}",
                    shown(wanted)
                ),
            ));
        }
        // A constant of an integral type narrows to a byte, a short or a
        // char it fits (JLS 5.2): only what cannot be a constant is said.
        let small = matches!(
            wanted.name.as_str(),
            "byte" | "short" | "char" | "Byte" | "Short" | "Character"
        ) && wanted.dimensions == 0;
        if small
            && matches!(given.name.as_str(), "int" | "char" | "short" | "byte")
            && given.dimensions == 0
        {
            return None;
        }
        if self.fits(&given, wanted, file)? {
            return None;
        }
        Some(error(
            value.start,
            value.end,
            format!(
                "Type mismatch: cannot convert from {} to {}",
                shown(&given),
                shown(wanted)
            ),
        ))
    }

    fn initializer_rules(&self, file: &FileView, declaration: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(written) = declaration.child("type") else {
            return reports;
        };
        if written.text == "var" {
            return reports;
        }
        let wanted = type_of_node(written);
        for declarator in declaration.all("variable_declarator") {
            let Some(value) = declarator.child("value") else {
                continue;
            };
            let mut wanted = wanted.clone();
            wanted.dimensions += declarator
                .child("dimensions")
                .map_or(0, |dimensions| dimensions.text.matches('[').count());
            reports.extend(self.mismatch(file, value, &wanted));
            reports.extend(self.unchecked(file, value, &wanted));
        }
        reports
    }

    fn assignment_rules(&self, file: &FileView, assignment: &Syn) -> Vec<Report> {
        let (Some(left), Some(right)) = (assignment.child("left"), assignment.child("right"))
        else {
            return Vec::new();
        };
        if assignment
            .child("operator")
            .is_some_and(|operator| operator.text != "=")
        {
            return Vec::new();
        }
        let Some(wanted) = self.certain(left, file) else {
            return Vec::new();
        };
        let mut reports: Vec<Report> = self.mismatch(file, right, &wanted).into_iter().collect();
        if wanted.arguments.is_empty() || right.kind != "identifier" {
            return reports;
        }
        let path = path_to(&file.tree, assignment.start);
        if !super::modern::suppressed(&path, "unchecked") {
            reports.extend(self.unchecked(file, right, &wanted));
        }
        reports
    }

    fn return_rules(&self, file: &FileView, statement: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        let Some(value) = statement
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "return" | ";"))
        else {
            return Vec::new();
        };
        let Some(method) = ancestors.iter().rev().find(|node| {
            matches!(
                node.kind.as_str(),
                "method_declaration" | "lambda_expression" | "class_body"
            )
        }) else {
            return Vec::new();
        };
        if method.kind != "method_declaration" {
            return Vec::new();
        }
        let Some(returned) = method
            .child("type")
            .filter(|returned| returned.kind != "void_type")
        else {
            return Vec::new();
        };
        if returned.text.len() == 1 || method.child("type_parameters").is_some() {
            return Vec::new();
        }
        let wanted = type_of_node(returned);
        let mut reports: Vec<Report> = self.mismatch(file, value, &wanted).into_iter().collect();
        reports.extend(self.unchecked(file, value, &wanted));
        reports
    }

    /// A raw value where a parameterized type is wanted.
    fn unchecked(&self, file: &FileView, value: &Syn, wanted: &Type) -> Option<Report> {
        if wanted.arguments.is_empty() || value.kind != "identifier" {
            return None;
        }
        let given = self.certain(value, file)?;
        if !given.arguments.is_empty() || given.dimensions != wanted.dimensions {
            return None;
        }
        let declaration = self.of_type(&given, file)?;
        declaration.node.child("type_parameters")?;
        let wanted_declaration = self.of_type(wanted, file)?;
        if !self.is_subtype(&declaration, &wanted_declaration)? {
            return None;
        }
        Some(warning(
            value.start,
            value.end,
            format!(
                "Type safety: The expression of type {} needs unchecked conversion to conform to {}",
                shown(&given),
                shown(wanted)
            ),
        ))
    }

    fn condition_rules(&self, file: &FileView, statement: &Syn) -> Vec<Report> {
        let Some(condition) = statement.child("condition") else {
            return Vec::new();
        };
        let inner = if condition.kind == "parenthesized_expression" {
            condition
                .children
                .iter()
                .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
        } else {
            Some(condition)
        };
        let Some(inner) = inner else {
            return Vec::new();
        };
        self.mismatch(file, inner, &named("boolean"))
            .into_iter()
            .collect()
    }

    fn index_rules(&self, file: &FileView, access: &Syn) -> Vec<Report> {
        let Some(index) = access.child("index") else {
            return Vec::new();
        };
        self.mismatch(file, index, &named("int"))
            .into_iter()
            .collect()
    }

    /// Two class types neither of which is the other's subtype.
    fn unrelated(&self, file: &FileView, from: &Type, to: &Type) -> bool {
        if is_primitive(from)
            || is_primitive(to)
            || from.dimensions > 0
            || to.dimensions > 0
            || is_variable(from)
            || is_variable(to)
            || from.name == "null"
        {
            return false;
        }
        let (Some(left), Some(right)) = (self.of_type(from, file), self.of_type(to, file)) else {
            return false;
        };
        if left.node.kind != "class_declaration" || right.node.kind != "class_declaration" {
            return false;
        }
        self.is_subtype(&left, &right) == Some(false)
            && self.is_subtype(&right, &left) == Some(false)
    }

    fn cast_rules(&self, file: &FileView, cast: &Syn) -> Vec<Report> {
        let (Some(written), Some(value)) = (cast.child("type"), cast.child("value")) else {
            return Vec::new();
        };
        let to = type_of_node(written);
        let Some(from) = self.certain(value, file) else {
            return Vec::new();
        };
        if !self.unrelated(file, &from, &to) {
            return Vec::new();
        }
        vec![error(
            cast.start,
            cast.end,
            format!("Cannot cast from {} to {}", shown(&from), shown(&to)),
        )]
    }

    fn instanceof_rules(&self, file: &FileView, test: &Syn) -> Vec<Report> {
        let (Some(left), Some(written)) = (test.child("left"), test.child("right")) else {
            return Vec::new();
        };
        let to = type_of_node(written);
        let Some(from) = self.certain(left, file) else {
            return Vec::new();
        };
        if !self.unrelated(file, &from, &to) {
            return Vec::new();
        }
        vec![error(
            test.start,
            test.end,
            format!(
                "Incompatible conditional operand types {} and {}",
                shown(&from),
                shown(&to)
            ),
        )]
    }

    fn operator_rules(&self, file: &FileView, expression: &Syn) -> Vec<Report> {
        let Some(operator) = expression
            .child("operator")
            .map(|operator| operator.text.clone())
        else {
            return Vec::new();
        };
        if !matches!(operator.as_str(), "&&" | "||") {
            return Vec::new();
        }
        let (Some(left), Some(right)) = (expression.child("left"), expression.child("right"))
        else {
            return Vec::new();
        };
        let (Some(left), Some(right)) = (self.certain(left, file), self.certain(right, file))
        else {
            return Vec::new();
        };
        let boolean = |written: &Type| numeric_of(written) == Some("boolean");
        if boolean(&left) && boolean(&right) {
            return Vec::new();
        }
        vec![error(
            expression.start,
            expression.end,
            format!(
                "The operator {operator} is undefined for the argument type(s) {}, {}",
                shown(&left),
                shown(&right)
            ),
        )]
    }

    /// `box.length` of a class with no such field, `box.size` of a private
    /// one of another class.
    fn field_rules(&self, file: &FileView, access: &Syn) -> Vec<Report> {
        let (Some(object), Some(field)) = (access.child("object"), access.child("field")) else {
            return Vec::new();
        };
        if field.kind != "identifier" || object.kind == "super" {
            return Vec::new();
        }
        // A type's name before it is a static access, or a package.
        if object.kind == "identifier"
            && self
                .name_in_scope(&object.text, file, object.start)
                .is_none_or(|found| is_type_declaration(found.node))
        {
            return Vec::new();
        }
        // `Document.OutputSettings.Syntax`: a type named through its outer.
        if object.kind == "field_access" && self.type_named(&collapse(&object.text), file).is_some()
        {
            return Vec::new();
        }
        let Some(receiver) = self.certain(object, file) else {
            return Vec::new();
        };
        if is_primitive(&receiver) || receiver.dimensions > 0 {
            return Vec::new();
        }
        let Some(owner) = self.of_type(&receiver, file) else {
            return Vec::new();
        };
        if owner.file.library
            || owner.file.language != crate::language::Language::Java
            || owner.node.kind != "class_declaration"
        {
            return Vec::new();
        }
        let lineage = self.lineage(owner.clone());
        if !lineage.complete || !self.supertypes_all_known(&lineage) {
            return Vec::new();
        }
        let mut declared = None;
        for above in &lineage.all {
            for member in &above
                .node
                .child("body")
                .map_or_else(Vec::new, |body| body.children.iter().collect::<Vec<_>>())
            {
                if member.kind == "field_declaration"
                    && member.all("variable_declarator").any(|declarator| {
                        declarator
                            .child("name")
                            .is_some_and(|named| named.text == field.text)
                    })
                {
                    declared = Some((above.clone(), *member));
                }
            }
            if declared.is_some() {
                break;
            }
        }
        match declared {
            None => {
                // A member type of the name is no field, but no error.
                let member_type = lineage.all.iter().any(|above| {
                    members_of(above.node).iter().any(|(member, named)| {
                        is_type_declaration(member) && named.text == field.text
                    })
                });
                if file.text.contains("lombok") || member_type {
                    return Vec::new();
                }
                vec![error(
                    field.start,
                    field.end,
                    format!("{} cannot be resolved or is not a field", field.text),
                )]
            }
            Some((owner, member)) => {
                let elsewhere = owner.file.uri != file.uri
                    || top_level(owner.file, owner.node.start).map(|node| node.start)
                        != top_level(file, access.start).map(|node| node.start);
                if modifiers_say(member, "private") && elsewhere {
                    vec![error(
                        field.start,
                        field.end,
                        format!(
                            "The field {}.{} is not visible",
                            owner.name.text, field.text
                        ),
                    )]
                } else {
                    Vec::new()
                }
            }
        }
    }

    /// `count` of an instance field read in a static method.
    fn static_field_rules(&self, file: &FileView, name: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        let Some(parent) = ancestors.last() else {
            return Vec::new();
        };
        let plain_use = !matches!(
            parent.kind.as_str(),
            "field_access"
                | "method_invocation"
                | "method_reference"
                | "variable_declarator"
                | "formal_parameter"
                | "catch_formal_parameter"
                | "scoped_identifier"
                | "labeled_statement"
                | "break_statement"
                | "continue_statement"
                | "element_value_pair"
                | "enum_constant"
                | "inferred_parameters"
                | "lambda_expression"
                | "class_declaration"
                | "method_declaration"
                | "import_declaration"
                | "package_declaration"
                | "annotation"
                | "marker_annotation"
                | "switch_label"
                | "resource"
        );
        let early = plain_use && in_constructor_call(ancestors);
        if !plain_use || !(early || in_static_method(ancestors)) {
            return Vec::new();
        }
        let Some(found) = self.name_in_scope(&name.text, file, name.start) else {
            return Vec::new();
        };
        if found.node.kind != "field_declaration"
            || modifiers_say(found.node, "static")
            || found.file.uri != file.uri
        {
            return Vec::new();
        }
        // The field of a class around the method: not one in between.
        let Some(owner) = self.owning_type(&found) else {
            return Vec::new();
        };
        let holder = ancestors.iter().rev().find(|node| {
            if early {
                node.kind == "constructor_declaration"
            } else {
                node.kind == "method_declaration"
            }
        });
        let owner_holds_method = holder.is_some_and(|method| {
            self.enclosing(file, method.start)
                .is_some_and(|enclosing| same(&enclosing, &owner))
        });
        if !owner_holds_method {
            return Vec::new();
        }
        let message = if early {
            format!(
                "Cannot refer to an instance field {} while explicitly invoking a constructor",
                name.text
            )
        } else {
            format!(
                "Cannot make a static reference to the non-static field {}",
                name.text
            )
        };
        vec![error(name.start, name.end, message)]
    }

    /// A class's supertypes: a final class extended, an interface as its
    /// superclass, a class as its interface, a sealed class that does not
    /// permit it, a cycle; and the constructors its superclass lacks.
    fn class_rules(&self, file: &FileView, class: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(name) = class.child("name") else {
            return reports;
        };
        if let Some(superclass) = class.child("superclass")
            && let Some(written) = superclass
                .children
                .iter()
                .find(|child| child.kind != "extends")
        {
            let shown_node = if written.kind == "generic_type" {
                written.children.first().unwrap_or(written)
            } else {
                written
            };
            if let Some(above) = self.of_type(&type_of_node(written), file) {
                match above.node.kind.as_str() {
                    "interface_declaration" => reports.push(error(
                        shown_node.start,
                        shown_node.end,
                        format!("The type {} cannot be the superclass of {}; a superclass must be a class", above.name.text, name.text),
                    )),
                    "class_declaration" if modifiers_say(above.node, "final") => {
                        reports.push(error(shown_node.start, shown_node.end, format!("The type {} cannot subclass the final class {}", name.text, above.name.text)));
                    }
                    "class_declaration" if modifiers_say(above.node, "sealed") => {
                        let permitted = above.node.children.iter().find(|child| child.kind == "permits").is_none_or(|permits| permits.walk().into_iter().any(|node| node.kind == "type_identifier" && node.text == name.text));
                        if !permitted {
                            reports.push(error(
                                shown_node.start,
                                shown_node.end,
                                format!("The class {} cannot extend the class {} as it is not a permitted subtype of {}", name.text, above.name.text, above.name.text),
                            ));
                        }
                    }
                    _ => {}
                }
                reports.extend(self.cycle(file, class, &above, shown_node));
                if above.node.kind == "class_declaration" {
                    reports.extend(self.implicit_super(file, class, &above));
                }
            }
        }
        if let Some(interfaces) = class
            .child("interfaces")
            .or_else(|| class.first("super_interfaces"))
        {
            for written in interfaces
                .walk()
                .into_iter()
                .filter(|node| node.kind == "type_list")
                .flat_map(|list| list.children.iter())
                .filter(|child| child.kind != ",")
            {
                let shown_node = if written.kind == "generic_type" {
                    written.children.first().unwrap_or(written)
                } else {
                    written
                };
                if let Some(above) = self.of_type(&type_of_node(written), file)
                    && above.node.kind == "class_declaration"
                {
                    reports.push(error(
                        shown_node.start,
                        shown_node.end,
                        format!("The type {} cannot be a superinterface of {}; a superinterface must be an interface", above.name.text, name.text),
                    ));
                }
            }
        }
        reports.extend(self.blank_finals(file, class));
        reports
    }

    /// `class A extends B` where B is below A: the hierarchy of the first
    /// declared is inconsistent, and the one that closes the cycle says so.
    fn cycle(&self, file: &FileView, class: &Syn, above: &Found<'_>, written: &Syn) -> Vec<Report> {
        let Some(this) = self.declared_type_of(file, class) else {
            return Vec::new();
        };
        let mut at = above.clone();
        let mut chain = vec![above.clone()];
        for _ in 0..16 {
            if same(&at, &this) {
                break;
            }
            let Some(superclass) = at.node.child("superclass").and_then(|superclass| {
                superclass
                    .children
                    .iter()
                    .find(|child| child.kind != "extends")
            }) else {
                return Vec::new();
            };
            let Some(next) = self.of_type(&type_of_node(superclass), at.file) else {
                return Vec::new();
            };
            chain.push(next.clone());
            at = next;
        }
        if !same(&at, &this) {
            return Vec::new();
        }
        // Every class of the cycle, in the file's order: the first is
        // inconsistent, the last closes it.
        let mut members: Vec<Found<'_>> = chain
            .iter()
            .filter(|found| found.file.uri == file.uri)
            .cloned()
            .collect();
        members.sort_by_key(|found| found.node.start);
        let (Some(first), Some(last)) = (members.first(), members.last()) else {
            return Vec::new();
        };
        let mut reports = Vec::new();
        if same(first, &this) {
            reports.push(error(
                this.name.start,
                this.name.end,
                format!(
                    "The hierarchy of the type {} is inconsistent",
                    this.name.text
                ),
            ));
        }
        if same(last, &this) {
            reports.push(error(
                written.start,
                written.end,
                format!(
                    "Cycle detected: a cycle exists in the type hierarchy between {} and {}",
                    this.name.text, above.name.text
                ),
            ));
        }
        reports
    }

    /// A class whose constructors call `super()` without arguments, of a
    /// superclass none of whose constructors takes none.
    fn implicit_super(&self, file: &FileView, class: &Syn, above: &Found<'_>) -> Vec<Report> {
        if above.file.library {
            return Vec::new();
        }
        let constructors_above: Vec<&Syn> = members_of(above.node)
            .into_iter()
            .filter(|(member, _)| member.kind == "constructor_declaration")
            .map(|(member, _)| member)
            .collect();
        if constructors_above.is_empty() {
            return Vec::new();
        }
        let takes_none = constructors_above.iter().any(|constructor| {
            let declared = parameters_of(constructor);
            declared.is_empty() || declared.len() == 1 && declared[0].kind == "spread_parameter"
        });
        if takes_none {
            return Vec::new();
        }
        let Some(name) = class.child("name") else {
            return Vec::new();
        };
        if class.text.contains("@") && file.text.contains("lombok") {
            return Vec::new();
        }
        let shown_super = format!("{}()", above.name.text);
        let own: Vec<(&Syn, &Syn)> = members_of(class)
            .into_iter()
            .filter(|(member, _)| member.kind == "constructor_declaration")
            .collect();
        if own.is_empty() {
            return vec![error(
                name.start,
                name.end,
                format!(
                    "Implicit super constructor {shown_super} is undefined for default constructor. Must define an explicit constructor"
                ),
            )];
        }
        let mut reports = Vec::new();
        for (constructor, named) in own {
            let calls = constructor.child("body").is_some_and(|body| {
                body.children
                    .iter()
                    .any(|statement| statement.kind == "explicit_constructor_invocation")
            });
            if !calls {
                let end = constructor
                    .child("parameters")
                    .map_or(named.end, |parameters| parameters.end);
                reports.push(error(named.start, end, format!("Implicit super constructor {shown_super} is undefined. Must explicitly invoke another constructor")));
            }
        }
        reports
    }

    /// A final field with no initializer in a class nothing could assign it in.
    fn blank_finals(&self, file: &FileView, class: &Syn) -> Vec<Report> {
        let Some(body) = class.child("body") else {
            return Vec::new();
        };
        let has_constructor_or_block = body.children.iter().any(|member| {
            matches!(
                member.kind.as_str(),
                "constructor_declaration" | "block" | "static_initializer"
            )
        });
        if has_constructor_or_block
            || file.text.contains("lombok")
            || class
                .first("modifiers")
                .is_some_and(|modifiers| modifiers.text.contains('@'))
        {
            return Vec::new();
        }
        let mut reports = Vec::new();
        for member in body
            .children
            .iter()
            .filter(|member| member.kind == "field_declaration" && modifiers_say(member, "final"))
        {
            for declarator in member.all("variable_declarator") {
                if declarator.child("value").is_none()
                    && let Some(name) = declarator.child("name")
                {
                    reports.push(error(
                        name.start,
                        name.end,
                        format!(
                            "The blank final field {} may not have been initialized",
                            name.text
                        ),
                    ));
                }
            }
        }
        reports
    }

    /// A method overriding one it cannot: a final one, with less
    /// visibility, throwing more, returning another type.
    fn override_rules(&self, file: &FileView, method: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(name) = method.child("name") else {
            return reports;
        };
        if modifiers_say(method, "private") {
            return reports;
        }
        let is_static = modifiers_say(method, "static");
        let Some(found) = self.declared_type_of(file, method) else {
            return reports;
        };
        let Some(owner) = self.owning_type(&found) else {
            return reports;
        };
        if owner.node.kind != "class_declaration" {
            return reports;
        }
        let Some(superclass) = self
            .supertypes(&owner)
            .into_iter()
            .find(|above| above.node.kind == "class_declaration")
        else {
            return reports;
        };
        if superclass.file.library {
            return reports;
        }
        let wanted = self.erased_parameter_types(&found);
        let overridden = members_of(superclass.node)
            .into_iter()
            .find_map(|(member, named)| {
                let candidate = Found {
                    file: superclass.file,
                    node: member,
                    name: named,
                    bindings: Bindings::new(),
                };
                (member.kind == "method_declaration"
                    && named.text == name.text
                    && self.erased_parameter_types(&candidate) == wanted
                    && !modifiers_say(member, "private")
                    && !modifiers_say(member, "static"))
                .then_some(candidate)
            });
        let Some(overridden) = overridden else {
            return reports;
        };
        let end = method
            .child("parameters")
            .map_or(name.end, |parameters| parameters.end);
        if is_static {
            reports.push(error(
                name.start,
                end,
                format!(
                    "This static method cannot hide the instance method from {}",
                    superclass.name.text
                ),
            ));
            return reports;
        }
        let base = format!(
            "{}.{}({})",
            superclass.name.text,
            name.text,
            Self::declared_parameters(&overridden)
        );
        if modifiers_say(overridden.node, "final") {
            reports.push(error(
                name.start,
                end,
                format!(
                    "Cannot override the final method from {}",
                    superclass.name.text
                ),
            ));
            return reports;
        }
        if visibility(method, false) < visibility(overridden.node, false) {
            reports.push(error(
                name.start,
                end,
                format!(
                    "Cannot reduce the visibility of the inherited method from {}",
                    superclass.name.text
                ),
            ));
        }
        if let (Some(mine), Some(theirs)) = (method.child("type"), overridden.node.child("type")) {
            let (mine_type, theirs_type) = (type_of_node(mine), type_of_node(theirs));
            let incompatible = if is_primitive(&mine_type)
                || is_primitive(&theirs_type)
                || mine.kind == "void_type"
                || theirs.kind == "void_type"
            {
                Some(mine.text != theirs.text)
            } else {
                self.fits(&mine_type, &theirs_type, file).map(|fits| !fits)
            };
            if incompatible == Some(true) {
                reports.push(error(
                    mine.start,
                    mine.end,
                    format!("The return type is incompatible with {base}"),
                ));
            }
        }
        if let Some(throws) = method.first("throws") {
            let allowed: Vec<Type> = overridden
                .node
                .first("throws")
                .map_or_else(Vec::new, throws_types);
            for thrown in throws_types(throws) {
                if self.is_checked(&thrown, file) != Some(true) {
                    continue;
                }
                let covered = allowed
                    .iter()
                    .any(|allowed| self.fits(&thrown, allowed, file) != Some(false));
                if !covered {
                    reports.push(error(
                        name.start,
                        throws.end,
                        format!(
                            "Exception {} is not compatible with throws clause in {base}",
                            shown(&thrown)
                        ),
                    ));
                }
            }
        }
        reports
    }

    /// `@Override` on a method no supertype declares, where every supertype
    /// is known.
    fn missing_override(&self, file: &FileView, method: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        // A method of a class declared by name, not of an anonymous one.
        let in_class = ancestors
            .last()
            .is_some_and(|body| body.kind == "class_body")
            && ancestors.len() >= 2
            && ancestors[ancestors.len() - 2].kind == "class_declaration";
        if !in_class {
            return Vec::new();
        }
        let Some(modifiers) = method.first("modifiers") else {
            return Vec::new();
        };
        if !modifiers.children.iter().any(|child| {
            child.kind == "marker_annotation"
                && matches!(
                    child.text.trim_start_matches('@').trim(),
                    "Override" | "java.lang.Override"
                )
        }) {
            return Vec::new();
        }
        let Some(name) = method.child("name") else {
            return Vec::new();
        };
        if modifiers_say(method, "static") || modifiers_say(method, "private") {
            return Vec::new();
        }
        let Some(found) = self.declared_type_of(file, method) else {
            return Vec::new();
        };
        let Some(owner) = self.owning_type(&found) else {
            return Vec::new();
        };
        if owner.node.kind != "class_declaration" {
            return Vec::new();
        }
        let lineage = self.lineage(owner.clone());
        if !lineage.complete || !self.supertypes_all_known(&lineage) {
            return Vec::new();
        }
        let arity = |declaration: &Syn| {
            declaration.child("parameters").map_or(0, |list| {
                list.children
                    .iter()
                    .filter(|parameter| {
                        matches!(
                            parameter.kind.as_str(),
                            "formal_parameter" | "spread_parameter"
                        )
                    })
                    .count()
            })
        };
        let wanted = arity(method);
        let declared = lineage
            .classes
            .iter()
            .chain(lineage.all.iter())
            .filter(|above| !same(above, &owner))
            .any(|above| {
                members_of(above.node).into_iter().any(|(member, named)| {
                    member.kind == "method_declaration"
                        && named.text == name.text
                        && arity(member) == wanted
                })
            });
        if declared {
            return Vec::new();
        }
        let end = method
            .child("parameters")
            .map_or(name.end, |parameters| parameters.end);
        vec![error(
            name.start,
            end,
            format!(
                "The method {}({}) of type {} must override or implement a supertype method",
                name.text,
                Self::declared_parameters(&found),
                owner.name.text
            ),
        )]
    }

    /// `s++` of a `String`.
    fn update_rules(&self, file: &FileView, update: &Syn) -> Vec<Report> {
        let Some(operand) = update
            .children
            .first()
            .filter(|first| !matches!(first.kind.as_str(), "++" | "--"))
            .or_else(|| update.children.get(1))
        else {
            return Vec::new();
        };
        let Some(given) = self.certain(operand, file) else {
            return Vec::new();
        };
        if given.name == "String" && given.dimensions == 0 {
            return vec![error(
                update.start,
                update.end,
                "Type mismatch: cannot convert from String to int".to_owned(),
            )];
        }
        Vec::new()
    }

    /// A resource whose `close()` throws a checked exception nothing handles.
    fn resource_rules(&self, file: &FileView, statement: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        let mut reports = Vec::new();
        let (Some(specification), Some(body)) = (
            statement.first("resource_specification"),
            statement.child("body"),
        ) else {
            return reports;
        };
        let mut around: Vec<&Syn> = ancestors.to_vec();
        around.push(statement);
        for resource in specification
            .children
            .iter()
            .filter(|child| child.kind == "resource")
        {
            let (Some(name), Some(written)) = (resource.child("name"), resource.child("type"))
            else {
                continue;
            };
            let class = if written.text == "var" {
                resource
                    .child("value")
                    .and_then(|value| self.certain(value, file))
            } else {
                Some(type_of_node(written))
            };
            let Some(found) = class.and_then(|class| self.of_type(&class, file)) else {
                continue;
            };
            let lineage = self.lineage(found);
            let close = lineage
                .classes
                .iter()
                .chain(lineage.all.iter())
                .find_map(|holder| {
                    members_of(holder.node)
                        .into_iter()
                        .map(|(member, _)| member)
                        .find(|member| {
                            member.kind == "method_declaration"
                                && member
                                    .child("name")
                                    .is_some_and(|named| named.text == "close")
                                && member.child("parameters").is_some_and(|list| {
                                    !list.children.iter().any(|parameter| {
                                        matches!(
                                            parameter.kind.as_str(),
                                            "formal_parameter" | "spread_parameter"
                                        )
                                    })
                                })
                        })
                });
            let Some(close) = close else { continue };
            for exception in close.first("throws").map_or_else(Vec::new, throws_types) {
                if self.is_checked(&exception, file) == Some(true)
                    && self.handled(file, body, &around, &exception) == Some(false)
                {
                    reports.push(error(name.start, name.end, format!("Unhandled exception type {} thrown by automatic close() invocation on {}", shown(&exception), name.text)));
                }
            }
        }
        reports
    }

    /// A `case` constant of a type the selector cannot take: an `int`
    /// where a `String` is switched on, and the other way round.
    fn switch_label_rules(&self, file: &FileView, switch: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(condition) = switch.child("condition") else {
            return reports;
        };
        let Some(inner) = condition
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
        else {
            return reports;
        };
        let Some(body) = switch.child("body") else {
            return reports;
        };
        let nodes = body.walk();
        if nodes
            .iter()
            .any(|node| matches!(node.kind.as_str(), "switch_expression" | "switch_statement"))
        {
            return reports;
        }
        let Some(selector) = self.certain(inner, file) else {
            return reports;
        };
        if selector.dimensions != 0 {
            return reports;
        }
        let string = selector.name == "String";
        let integral = matches!(
            numeric_of(&selector),
            Some("int" | "short" | "byte" | "char")
        );
        if !string && !integral {
            return reports;
        }
        for label in nodes.into_iter().filter(|node| node.kind == "switch_label") {
            for constant in label.children.iter().filter(|child| {
                !matches!(child.kind.as_str(), "case" | "default" | ":" | "," | "->")
            }) {
                let Some(given) = self.certain(constant, file) else {
                    continue;
                };
                if given.name == "null" || given.dimensions != 0 {
                    continue;
                }
                let given_string = given.name == "String";
                if (string && !given_string) || (integral && given_string) {
                    reports.push(error(
                        constant.start,
                        constant.end,
                        format!(
                            "Case constant of type {} is incompatible with switch selector type {}",
                            shown(&given),
                            shown(&selector)
                        ),
                    ));
                }
            }
        }
        reports
    }

    /// Whether a throwable type is checked: `None` where it is not known.
    fn is_checked(&self, thrown: &Type, file: &FileView) -> Option<bool> {
        let declaration = self.of_type(thrown, file)?;
        let lineage = self.lineage(declaration);
        let names: Vec<&str> = lineage
            .classes
            .iter()
            .map(|class| class.name.text.as_str())
            .collect();
        if names.contains(&"RuntimeException") || names.contains(&"Error") {
            return Some(false);
        }
        if !lineage.complete {
            return None;
        }
        Some(names.contains(&"Throwable"))
    }

    /// `Map<String>`, and a type argument outside its parameter's bound.
    fn generic_rules(&self, file: &FileView, generic: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(head) = generic.children.first() else {
            return reports;
        };
        let Some(arguments) = generic
            .child("type_arguments")
            .or_else(|| generic.first("type_arguments"))
        else {
            return reports;
        };
        let given: Vec<&Syn> = arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | ","))
            .collect();
        if given.is_empty() {
            return reports;
        }
        let Some(declaration) = self.type_named(&collapse(&head.text), file) else {
            return reports;
        };
        let declared = super::type_parameter_names(declaration.node);
        if declared.is_empty() {
            return reports;
        }
        if declared.len() != given.len() {
            let shown_given: Vec<String> = given
                .iter()
                .map(|argument| shown(&type_of_node(argument)))
                .collect();
            reports.push(error(
                head.start,
                head.end,
                format!(
                    "Incorrect number of arguments for type {}<{}>; it cannot be parameterized with arguments <{}>",
                    declaration.name.text,
                    declared.join(","),
                    shown_given.join(", ")
                ),
            ));
            return reports;
        }
        let bounds = type_parameter_bounds(declaration.node);
        for (argument, (variable, bound)) in given.iter().zip(&bounds) {
            let Some(bound) = bound else { continue };
            if argument.kind == "wildcard" {
                continue;
            }
            let written = type_of_node(argument);
            if self.fits(&written, bound, file) == Some(false) {
                reports.push(error(
                    argument.start,
                    argument.end,
                    format!(
                        "Bound mismatch: The type {} is not a valid substitute for the bounded parameter <{variable} extends {}> of the type {}<{}>",
                        shown(&written),
                        shown(bound),
                        declaration.name.text,
                        declared.join(",")
                    ),
                ));
            }
        }
        reports
    }

    /// A type's name written where it names no type, and a generic type
    /// written raw.
    pub(super) fn type_name_rules(
        &self,
        file: &FileView,
        name: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let Some(parent) = ancestors.last() else {
            return Vec::new();
        };
        if parent.kind == "scoped_type_identifier" {
            return self.qualified_type_rules(file, parent, name, ancestors);
        }
        let head_of_generic = parent.kind == "generic_type"
            && parent
                .children
                .first()
                .is_some_and(|first| std::ptr::eq(first, name));
        let position = if head_of_generic {
            ancestors.get(ancestors.len().wrapping_sub(2))
        } else {
            Some(parent)
        };
        let Some(position) = position else {
            return Vec::new();
        };
        let typed_here = match position.kind.as_str() {
            "local_variable_declaration" | "field_declaration" | "formal_parameter" => position
                .child("type")
                .is_some_and(|written| written.start == name.start),
            "method_declaration" => position
                .child("type")
                .is_some_and(|written| written.start == name.start),
            "object_creation_expression" => position
                .child("type")
                .is_some_and(|written| written.start == name.start),
            _ => false,
        };
        // Where a type is named that is no variable's, no method's and no
        // creation's: a supertype, a `throws`, a type argument, a cast. An
        // unknown name is an error there as anywhere, but a raw generic
        // type is warned of only where [`typed_here`] says.
        let named_elsewhere = !typed_here
            && match position.kind.as_str() {
                "superclass" | "type_list" | "throws" | "type_arguments" => true,
                "cast_expression" => position
                    .child("type")
                    .is_some_and(|written| written.start == name.start),
                _ => false,
            };
        if !typed_here && !named_elsewhere {
            return Vec::new();
        }
        let in_scope_variable = ancestors
            .iter()
            .any(|node| super::type_parameter_names(node).contains(&name.text));
        if in_scope_variable || name.text == "var" {
            return Vec::new();
        }
        // A type of another package only through an import.
        let declaration = self
            .type_named(&name.text, file)
            .filter(|found| self.visible_by_simple_name(found, file));
        let Some(declaration) = declaration else {
            if !self.type_is_missing(&name.text, file) {
                return Vec::new();
            }
            return vec![error(
                name.start,
                name.end,
                format!("{} cannot be resolved to a type", name.text),
            )];
        };
        let declared = super::type_parameter_names(declaration.node);
        let raw = typed_here
            && !head_of_generic
            && !declared.is_empty()
            && declaration.node.kind != "annotation_type_declaration";
        if !raw {
            return Vec::new();
        }
        vec![warning(
            name.start,
            name.end,
            format!(
                "{} is a raw type. References to generic type {}<{}> should be parameterized",
                name.text,
                declaration.name.text,
                declared.join(",")
            ),
        )]
    }

    /// A type written with its package (`java.util.List l`): a raw type
    /// where it is the type of a variable, a parameter or a method and
    /// names a generic type, reported over the whole name.
    fn qualified_type_rules(
        &self,
        file: &FileView,
        scoped: &Syn,
        name: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        if !scoped
            .children
            .last()
            .is_some_and(|last| std::ptr::eq(last, name))
            || !scoped.text.starts_with(char::is_lowercase)
        {
            return Vec::new();
        }
        let Some(position) = ancestors
            .len()
            .checked_sub(2)
            .and_then(|at| ancestors.get(at))
        else {
            return Vec::new();
        };
        let typed_here = matches!(
            position.kind.as_str(),
            "local_variable_declaration"
                | "field_declaration"
                | "formal_parameter"
                | "method_declaration"
        ) && position
            .child("type")
            .is_some_and(|written| written.start == scoped.start);
        if !typed_here {
            return Vec::new();
        }
        let Some(declaration) = self.type_named(&scoped.text, file).filter(|found| {
            found.name.text == name.text
                && found
                    .file
                    .tree
                    .children
                    .iter()
                    .any(|node| std::ptr::eq(node, found.node))
        }) else {
            return Vec::new();
        };
        let declared = super::type_parameter_names(declaration.node);
        if declared.is_empty() || declaration.node.kind == "annotation_type_declaration" {
            return Vec::new();
        }
        vec![warning(
            scoped.start,
            scoped.end,
            format!(
                "{} is a raw type. References to generic type {}<{}> should be parameterized",
                name.text,
                declaration.name.text,
                declared.join(",")
            ),
        )]
    }

    /// Whether a file names a type by its simple name without importing it:
    /// one of its own, of its package or of `java.lang`, or a member type.
    pub(super) fn visible_by_simple_name(&self, found: &Found<'_>, file: &FileView) -> bool {
        if found.file.uri == file.uri || found.node.kind == "type_parameter" {
            return true;
        }
        let top_level = found
            .file
            .tree
            .children
            .iter()
            .any(|node| std::ptr::eq(node, found.node));
        if !top_level {
            return true;
        }
        let package = self.package(found.file).unwrap_or_default();
        if package == self.package(file).unwrap_or_default() || package == "java.lang" {
            return true;
        }
        let qualified = if package.is_empty() {
            found.name.text.clone()
        } else {
            format!("{package}.{}", found.name.text)
        };
        imports(file).iter().any(|import| {
            !import.is_static
                && (import.wildcard && import.name == package
                    || !import.wildcard && import.name == qualified)
        })
    }

    /// Whether `file` names a type `name` that nothing answers to: none it
    /// declares, none of its package or of `java.lang`, none an import
    /// brings. Said only where the JDK is read and no import may bring it:
    /// an import of a library not read yet, or of a package all the same,
    /// is no error of the name's.
    pub(super) fn type_is_missing(&self, name: &str, file: &FileView) -> bool {
        let visible = self
            .type_named(name, file)
            .filter(|found| self.visible_by_simple_name(found, file));
        if visible.is_some() || file.text.contains("lombok") || self.libraries_resolving() {
            return false;
        }
        let jdk_read = self
            .type_named("java.lang.Object", file)
            .is_some_and(|object| object.file.library);
        if !jdk_read {
            return false;
        }
        // A static import may import a member type too.
        !imports(file).iter().any(|import| {
            let brings = import.wildcard || import.last_segment() == name;
            brings
                && (import.is_static
                    || self
                        .import_missing_prefix(&import.name, import.wildcard, file)
                        .is_none())
        })
    }

    /// How many of the supertypes a declaration writes are types nothing
    /// answers to ([`Self::type_is_missing`]): Eclipse leaves them out of
    /// the hierarchy it reads, so the members it finds are those of the
    /// rest.
    pub(super) fn missing_supertypes(&self, of: &Found<'_>) -> usize {
        if of.file.library {
            return 0;
        }
        let mut written: Vec<&Syn> = Vec::new();
        if of.node.kind == "object_creation_expression" {
            written.extend(of.node.child("type"));
        } else {
            for list in of.node.children.iter().filter(|child| {
                matches!(
                    child.kind.as_str(),
                    "superclass"
                        | "super_interfaces"
                        | "extends_interfaces"
                        | "interface_type_list"
                )
            }) {
                written.extend(super::outermost_types(list));
            }
        }
        written
            .into_iter()
            .filter(|named| {
                let head = if named.kind == "generic_type" {
                    named.children.first()
                } else {
                    Some(*named)
                };
                head.is_some_and(|head| {
                    head.kind == "type_identifier" && self.type_is_missing(&head.text, of.file)
                })
            })
            .count()
    }

    /// How many leading segments of an import's name make the first
    /// package nothing declares, as Eclipse names it (`org.library` of
    /// `org.library.Base`). `None` where every package the name walks
    /// through is there, or the walk reaches a type. The type itself (the
    /// last segment of a single-type import) is not a package.
    pub(super) fn import_missing_prefix(
        &self,
        written: &str,
        wildcard: bool,
        file: &FileView,
    ) -> Option<usize> {
        // The JDK's own packages are all there in a JDK, however many of its
        // sources are read.
        const JDK_ROOTS: &[&str] = &[
            "java.",
            "javax.",
            "jdk.",
            "sun.",
            "com.sun.",
            "org.w3c.",
            "org.xml.",
            "org.ietf.",
            "org.omg.",
        ];
        if JDK_ROOTS.iter().any(|root| written.starts_with(root)) || self.libraries_resolving() {
            return None;
        }
        let segments: Vec<&str> = written.split('.').collect();
        let packages = if wildcard {
            segments.len()
        } else {
            segments.len().saturating_sub(1)
        };
        let mut prefix = String::new();
        for (index, segment) in segments.iter().take(packages).enumerate() {
            if !prefix.is_empty() {
                prefix.push('.');
            }
            prefix.push_str(segment);
            // `org` and `com` are packages of any JDK (`org.w3c`, `com.sun`).
            if self.package_exists(&prefix) || index == 0 && matches!(*segment, "org" | "com") {
                continue;
            }
            if self.type_named(&prefix, file).is_some() {
                return None;
            }
            return Some(index + 1);
        }
        None
    }

    /// The checked exceptions a node throws: a `throw`'s, a call's or a
    /// creation's declared ones. `None` where it cannot tell.
    fn thrown_by(&self, file: &FileView, node: &Syn) -> Option<Vec<Type>> {
        match node.kind.as_str() {
            "throw_statement" => {
                let value = node
                    .children
                    .iter()
                    .find(|child| !matches!(child.kind.as_str(), "throw" | ";"))?;
                // A caught exception thrown again throws what the try did.
                if value.kind == "identifier"
                    && self
                        .name_in_scope(&value.text, file, value.start)
                        .is_none_or(|found| found.node.kind == "catch_formal_parameter")
                {
                    return None;
                }
                Some(vec![self.certain(value, file)?])
            }
            "method_invocation" => {
                let method = self.invoked(node, file)?;
                if method.node.kind != "method_declaration" {
                    return None;
                }
                if self.overloads_throw_differently(&method, node) {
                    return None;
                }
                Some(
                    method
                        .node
                        .first("throws")
                        .map_or_else(Vec::new, throws_types),
                )
            }
            "object_creation_expression" => {
                let constructor = self.created(node, file)?;
                if constructor.node.kind != "constructor_declaration" {
                    // The class itself stands for a default constructor only
                    // where it declares none: else the one called is not found.
                    let declares = members_of(constructor.node)
                        .into_iter()
                        .any(|(member, _)| member.kind == "constructor_declaration");
                    return if declares { None } else { Some(Vec::new()) };
                }
                if self.overloads_throw_differently(&constructor, node) {
                    return None;
                }
                Some(
                    constructor
                        .node
                        .first("throws")
                        .map_or_else(Vec::new, throws_types),
                )
            }
            _ => Some(Vec::new()),
        }
    }

    /// Whether another declaration of the same name and parameter count in
    /// the same type throws other than `found` does: the overload a call
    /// picks is then not known for certain, and so neither is what it throws.
    fn overloads_throw_differently(&self, found: &Found<'_>, call: &Syn) -> bool {
        let Some(owner) = path_to(&found.file.tree, found.node.start)
            .into_iter()
            .rev()
            .find(|node| is_type_declaration(node))
        else {
            return false;
        };
        let throws = |node: &Syn| {
            node.first("throws")
                .map(|clause| collapse(&clause.text))
                .unwrap_or_default()
        };
        let count = parameters_of(found.node).len();
        // One that takes other arguments than the call gives is not the one
        // it calls (the first is taken where the overloads cannot be told apart).
        let given = call.child("arguments").map_or(0, |arguments| {
            arguments
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                .count()
        });
        let varargs = parameters_of(found.node)
            .iter()
            .any(|parameter| parameter.kind == "spread_parameter");
        if !varargs && count != given {
            return true;
        }
        members_of(owner).into_iter().any(|(member, name)| {
            member.kind == found.node.kind
                && name.text == found.name.text
                && member.start != found.node.start
                && parameters_of(member).len() == count
                && throws(member) != throws(found.node)
        })
    }

    /// Whether a thrown type is handled where `node` is: by a `catch`
    /// around it or the method's `throws`. `None` where it cannot tell (a
    /// lambda, an initializer).
    fn handled(
        &self,
        file: &FileView,
        node: &Syn,
        ancestors: &[&Syn],
        thrown: &Type,
    ) -> Option<bool> {
        for (index, around) in ancestors.iter().enumerate().rev() {
            match around.kind.as_str() {
                "try_statement" | "try_with_resources_statement" => {
                    let in_body = around
                        .child("body")
                        .is_some_and(|body| body.start <= node.start && node.end <= body.end);
                    if !in_body {
                        continue;
                    }
                    for clause in around
                        .children
                        .iter()
                        .filter(|child| child.kind == "catch_clause")
                    {
                        for caught in catch_types(clause) {
                            if self.fits(thrown, &caught, file) != Some(false) {
                                return Some(true);
                            }
                        }
                    }
                }
                "method_declaration" | "constructor_declaration" => {
                    let throws = around.first("throws").map_or_else(Vec::new, throws_types);
                    for declared in throws {
                        match self.fits(thrown, &declared, file) {
                            Some(true) => return Some(true),
                            None => return None,
                            Some(false) => {}
                        }
                    }
                    let _ = index;
                    return Some(false);
                }
                "lambda_expression" | "static_initializer" | "field_declaration" | "class_body"
                | "block"
                    if around.kind != "block" =>
                {
                    return None;
                }
                _ => {}
            }
        }
        None
    }

    fn unhandled_reports(&self, file: &FileView, node: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        let Some(thrown) = self.thrown_by(file, node) else {
            return Vec::new();
        };
        let mut reports = Vec::new();
        for exception in thrown {
            if self.is_checked(&exception, file) != Some(true) {
                continue;
            }
            if self.handled(file, node, ancestors, &exception) == Some(false) {
                reports.push(error(
                    node.start,
                    node.end,
                    format!("Unhandled exception type {}", shown(&exception)),
                ));
            }
        }
        reports
    }

    fn unhandled(&self, file: &FileView, node: &Syn, ancestors: &[&Syn]) -> Vec<Report> {
        self.unhandled_reports(file, node, ancestors)
    }

    /// The catch blocks of a `try` that cannot run: one of a checked
    /// exception the body never throws, one after a catch of its
    /// superclass. And what the body's calls throw that nothing handles.
    fn catch_rules(&self, file: &FileView, statement: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(body) = statement.child("body") else {
            return reports;
        };
        let clauses: Vec<&Syn> = statement
            .children
            .iter()
            .filter(|child| child.kind == "catch_clause")
            .collect();
        let mut earlier: Vec<Type> = Vec::new();
        // What the body throws, where every part of it is known.
        let mut thrown: Option<Vec<Type>> = Some(Vec::new());
        for node in body.walk() {
            if matches!(node.kind.as_str(), "lambda_expression" | "class_body") {
                thrown = None;
                break;
            }
            if matches!(
                node.kind.as_str(),
                "throw_statement" | "method_invocation" | "object_creation_expression"
            ) {
                match (self.thrown_by(file, node), &mut thrown) {
                    (Some(more), Some(all)) => all.extend(more),
                    _ => thrown = None,
                }
            }
        }
        for clause in clauses {
            for (caught, written) in catch_types(clause)
                .into_iter()
                .zip(catch_type_nodes(clause))
            {
                if let Some(above) = earlier
                    .iter()
                    .find(|above| self.fits(&caught, above, file) == Some(true))
                {
                    reports.push(error(
                        written.start,
                        written.end,
                        format!("Unreachable catch block for {}. It is already handled by the catch block for {}", shown(&caught), shown(above)),
                    ));
                    continue;
                }
                let name = caught.name.rsplit('.').next().unwrap_or(&caught.name);
                if matches!(name, "Exception" | "Throwable")
                    || self.is_checked(&caught, file) != Some(true)
                {
                    earlier.push(caught);
                    continue;
                }
                if let Some(thrown) = &thrown {
                    let throws_it = thrown.iter().any(|exception| {
                        self.fits(exception, &caught, file) != Some(false)
                            || self.fits(&caught, exception, file) != Some(false)
                    });
                    if !throws_it {
                        reports.push(error(
                            written.start,
                            written.end,
                            format!("Unreachable catch block for {}. This exception is never thrown from the try statement body", shown(&caught)),
                        ));
                    }
                }
                earlier.push(caught);
            }
        }
        reports
    }

    /// An enum `switch` expression without `default` that leaves constants out.
    fn switch_expression_rules(
        &self,
        file: &FileView,
        switch: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let Some(parent) = ancestors.last() else {
            return Vec::new();
        };
        if matches!(
            parent.kind.as_str(),
            "block" | "expression_statement" | "switch_block_statement_group" | "constructor_body"
        ) {
            return Vec::new();
        }
        let Some(condition) = switch.child("condition") else {
            return Vec::new();
        };
        let Some(inner) = condition
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), "(" | ")"))
        else {
            return Vec::new();
        };
        let Some(body) = switch.child("body") else {
            return Vec::new();
        };
        let labels: Vec<&Syn> = body
            .walk()
            .into_iter()
            .filter(|node| node.kind == "switch_label")
            .collect();
        if labels
            .iter()
            .any(|label| label.children.iter().any(|child| child.kind == "default"))
        {
            return Vec::new();
        }
        let Some(switched) = self.certain(inner, file) else {
            return Vec::new();
        };
        let Some(declaration) = self.of_type(&switched, file) else {
            return Vec::new();
        };
        if declaration.node.kind != "enum_declaration" {
            return Vec::new();
        }
        let constants: Vec<String> = declaration
            .node
            .child("body")
            .map(|body| {
                body.children
                    .iter()
                    .filter(|child| child.kind == "enum_constant")
                    .filter_map(|constant| constant.child("name"))
                    .map(|name| name.text.clone())
                    .collect()
            })
            .unwrap_or_default();
        let covered: Vec<&str> = labels
            .iter()
            .flat_map(|label| label.children.iter())
            .filter(|child| child.kind == "identifier")
            .map(|child| child.text.as_str())
            .collect();
        if constants
            .iter()
            .all(|constant| covered.contains(&constant.as_str()))
        {
            return Vec::new();
        }
        vec![error(
            inner.start,
            inner.end,
            "A Switch expression should cover all possible values".to_owned(),
        )]
    }

    /// A use of a type that is deprecated, from another file and outside
    /// anything deprecated itself.
    fn deprecated_type_rules(
        &self,
        file: &FileView,
        name: &Syn,
        ancestors: &[&Syn],
    ) -> Vec<Report> {
        let Some(parent) = ancestors.last() else {
            return Vec::new();
        };
        if matches!(
            parent.kind.as_str(),
            "scoped_type_identifier" | "import_declaration" | "scoped_identifier"
        ) || is_type_declaration(parent)
            && parent
                .child("name")
                .is_some_and(|declared| declared.start == name.start)
        {
            return Vec::new();
        }
        // Of the types the file imports by name.
        let Some(import) = imports(file).into_iter().find(|import| {
            !import.is_static
                && !import.wildcard
                && import.name.rsplit('.').next() == Some(name.text.as_str())
        }) else {
            return Vec::new();
        };
        let Some(found) = self
            .type_named(&import.name, file)
            .filter(|found| is_type_declaration(found.node) && found.name.text == name.text)
        else {
            return Vec::new();
        };
        if found.file.uri == file.uri || !super::tokens::is_deprecated(found.file, found.node) {
            return Vec::new();
        }
        if ancestors.iter().any(|around| {
            matches!(
                around.kind.as_str(),
                "class_declaration"
                    | "interface_declaration"
                    | "enum_declaration"
                    | "record_declaration"
                    | "method_declaration"
                    | "constructor_declaration"
                    | "field_declaration"
            ) && super::tokens::is_deprecated(file, around)
        }) {
            return Vec::new();
        }
        vec![warning(
            name.start,
            name.end,
            type_deprecation_message(&name.text, &found),
        )]
    }

    /// An import of a deprecated type (which Eclipse reports below Java 9).
    fn deprecated_import_rules(&self, file: &FileView, import: &Syn) -> Vec<Report> {
        if import
            .children
            .iter()
            .any(|child| matches!(child.kind.as_str(), "static" | "asterisk"))
        {
            return Vec::new();
        }
        let Some(name) = import
            .children
            .iter()
            .find(|child| child.kind == "scoped_identifier")
        else {
            return Vec::new();
        };
        let written = collapse(&name.text);
        let Some(found) = self
            .type_named(&written, file)
            .filter(|found| is_type_declaration(found.node))
        else {
            return Vec::new();
        };
        if found.file.uri == file.uri || !super::tokens::is_deprecated(found.file, found.node) {
            return Vec::new();
        }
        let simple = written.rsplit('.').next().unwrap_or(&written);
        vec![warning(
            name.start,
            name.end,
            type_deprecation_message(simple, &found),
        )]
    }

    /// An import of a type its package does not have.
    fn import_rules(&self, file: &FileView, import: &Syn) -> Vec<Report> {
        let is = |kind: &str| import.children.iter().any(|child| child.kind == kind);
        if is("static") {
            return Vec::new();
        }
        let wildcard = is("asterisk");
        let Some(name) = import.children.iter().find(|child| {
            child.kind == "scoped_identifier" || wildcard && child.kind == "identifier"
        }) else {
            return Vec::new();
        };
        // A package nothing declares: Eclipse names the first one that is not
        // there, from the start of the name to the end of that segment.
        let jdk_read = self
            .type_named("java.lang.Object", file)
            .is_some_and(|object| object.file.library);
        if jdk_read
            && !file.text.contains("lombok")
            && let Some(count) = self.import_missing_prefix(&collapse(&name.text), wildcard, file)
        {
            let mut ends = Vec::new();
            segment_ends(name, &mut ends);
            if let Some(end) = ends.get(count - 1) {
                let written: Vec<String> = collapse(&name.text)
                    .split('.')
                    .take(count)
                    .map(str::to_owned)
                    .collect();
                return vec![error(
                    name.start,
                    *end,
                    format!("The import {} cannot be resolved", written.join(".")),
                )];
            }
        }
        if wildcard {
            return Vec::new();
        }
        let written = collapse(&name.text);
        let Some((package, _)) = written.rsplit_once('.') else {
            return Vec::new();
        };
        if self.type_named(&written, file).is_some()
            || !self.package_exists(package)
            || self.package_exists(&written)
        {
            return Vec::new();
        }
        // A name the file goes on to use may be a type these sources leave
        // out of a package they only have part of: said where it is sure,
        // of an import nothing names.
        let simple = written.rsplit('.').next().unwrap_or(&written);
        let mentioned = file.text.match_indices(simple).any(|(at, _)| {
            !file.text[..at].ends_with('.') && !file.text[..at].trim_end().ends_with("import")
        });
        let named_elsewhere = file.text.matches(simple).count() > 1
            || mentioned && file.text.matches(simple).count() > 1;
        if named_elsewhere {
            return Vec::new();
        }
        vec![error(
            name.start,
            name.end,
            format!("The import {written} cannot be resolved"),
        )]
    }

    /// A closeable created in the arguments of a wrapper's constructor (a
    /// class that is a `FilterInputStream`): the wrapper takes the first
    /// argument over, the others are never closed.
    fn wrapper_argument_leaks(&self, file: &FileView, creation: &Syn) -> Vec<Report> {
        let mut reports = Vec::new();
        let Some(arguments) = creation.child("arguments") else {
            return reports;
        };
        let candidates: Vec<&Syn> = arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .skip(1)
            .filter(|argument| {
                argument.kind == "object_creation_expression"
                    && !argument
                        .children
                        .iter()
                        .any(|child| child.kind == "class_body")
            })
            .collect();
        if candidates.is_empty() {
            return reports;
        }
        let Some(wrapper) = self
            .certain(creation, file)
            .and_then(|typed| self.of_type(&typed, file))
        else {
            return reports;
        };
        if !self
            .with_supertypes(&wrapper)
            .iter()
            .any(|above| above.file.library && above.name.text == "FilterInputStream")
        {
            return reports;
        }
        for argument in candidates {
            let Some(class) = self
                .certain(argument, file)
                .and_then(|typed| self.of_type(&typed, file))
            else {
                continue;
            };
            if RESOURCE_FREE_TYPES.contains(&class.name.text.as_str()) {
                continue;
            }
            if self
                .with_supertypes(&class)
                .iter()
                .any(|above| matches!(above.name.text.as_str(), "AutoCloseable" | "Closeable"))
            {
                reports.push(warning(
                    argument.start,
                    argument.end,
                    "Resource leak: '<unassigned Closeable value>' is never closed".to_string(),
                ));
            }
        }
        reports
    }

    /// The null a local can only hold where it is dereferenced, and a
    /// resource a local holds that it never closes.
    fn null_and_resource_rules(&self, file: &FileView) -> Vec<Report> {
        let mut reports = Vec::new();
        // A closeable created and dropped on the spot.
        for statement in file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "expression_statement")
        {
            let Some(created) = statement
                .children
                .iter()
                .find(|child| child.kind == "object_creation_expression")
            else {
                continue;
            };
            if created
                .children
                .iter()
                .any(|child| child.kind == "class_body")
            {
                continue;
            }
            let Some(typed) = self.certain(created, file) else {
                continue;
            };
            let Some(class) = self.of_type(&typed, file) else {
                continue;
            };
            if !class.file.library || RESOURCE_FREE_TYPES.contains(&class.name.text.as_str()) {
                continue;
            }
            if self
                .with_supertypes(&class)
                .iter()
                .any(|above| matches!(above.name.text.as_str(), "AutoCloseable" | "Closeable"))
            {
                reports.push(warning(
                    created.start,
                    created.end,
                    "Resource leak: '<unassigned Closeable value>' is never closed".to_string(),
                ));
            }
        }
        for creation in file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "object_creation_expression")
        {
            reports.extend(self.wrapper_argument_leaks(file, creation));
        }
        for declaration in file
            .tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "local_variable_declaration")
        {
            let path = path_to(&file.tree, declaration.start);
            let Some(block) = path
                .iter()
                .rev()
                .find(|node| matches!(node.kind.as_str(), "block" | "constructor_body"))
            else {
                continue;
            };
            if !block
                .children
                .iter()
                .any(|child| std::ptr::eq(child, declaration))
            {
                continue;
            }
            for declarator in declaration.all("variable_declarator") {
                let (Some(name), Some(value)) =
                    (declarator.child("name"), declarator.child("value"))
                else {
                    continue;
                };
                let after: Vec<&Syn> = block
                    .children
                    .iter()
                    .filter(|child| child.start >= declaration.end)
                    .collect();
                let mentions: Vec<(&Syn, Vec<&Syn>)> = after
                    .iter()
                    .flat_map(|statement| {
                        let mut found = Vec::new();
                        each_with_ancestors(statement, &mut Vec::new(), &mut |node, ancestors| {
                            if node.kind == "identifier" && node.text == name.text {
                                found.push((node, ancestors.to_vec()));
                            }
                        });
                        found
                    })
                    .collect();
                let assigned_again = mentions.iter().any(|(node, ancestors)| {
                    ancestors.last().is_some_and(|parent| {
                        parent.kind == "assignment_expression"
                            && parent
                                .child("left")
                                .is_some_and(|left| left.start == node.start)
                            || parent.kind == "update_expression"
                    })
                });
                if assigned_again {
                    continue;
                }
                if value.kind == "null_literal" {
                    // The first dereference in a statement of the block itself.
                    for (node, ancestors) in &mentions {
                        let Some(parent) = ancestors.last() else {
                            continue;
                        };
                        let dereferenced =
                            matches!(parent.kind.as_str(), "method_invocation" | "field_access")
                                && parent.child("object").is_some_and(|object| {
                                    object.start == node.start && object.end == node.end
                                });
                        let straight = !ancestors.iter().any(|around| {
                            matches!(
                                around.kind.as_str(),
                                "if_statement"
                                    | "while_statement"
                                    | "for_statement"
                                    | "enhanced_for_statement"
                                    | "do_statement"
                                    | "lambda_expression"
                                    | "try_statement"
                                    | "switch_expression"
                                    | "ternary_expression"
                                    | "binary_expression"
                                    | "class_body"
                            )
                        });
                        let compared = mentions.iter().any(|(_, ancestors)| {
                            ancestors
                                .last()
                                .is_some_and(|parent| parent.kind == "binary_expression")
                        });
                        if dereferenced && straight && !compared {
                            reports.push(warning(node.start, node.end, format!("Null pointer access: The variable {} can only be null at this location", name.text)));
                        }
                        break;
                    }
                    continue;
                }
                if value.kind != "object_creation_expression" {
                    continue;
                }
                let Some(created) = self.certain(value, file) else {
                    continue;
                };
                let Some(class) = self.of_type(&created, file) else {
                    continue;
                };
                if !class.file.library || RESOURCE_FREE_TYPES.contains(&class.name.text.as_str()) {
                    continue;
                }
                let closeable = self
                    .with_supertypes(&class)
                    .iter()
                    .any(|above| matches!(above.name.text.as_str(), "AutoCloseable" | "Closeable"));
                if !closeable {
                    continue;
                }
                // Closed, handed on or kept: then it is not this method's to close.
                let escapes = mentions.iter().any(|(node, ancestors)| {
                    let Some(parent) = ancestors.last() else {
                        return true;
                    };
                    match parent.kind.as_str() {
                        "method_invocation" => {
                            parent
                                .child("object")
                                .is_none_or(|object| object.start != node.start)
                                || parent
                                    .child("name")
                                    .is_some_and(|called| called.text == "close")
                        }
                        "field_access" | "array_access" => false,
                        _ => true,
                    }
                });
                if !escapes {
                    reports.push(warning(
                        name.start,
                        name.end,
                        format!("Resource leak: '{}' is never closed", name.text),
                    ));
                }
            }
        }
        reports
    }
}

const RESOURCE_FREE_TYPES: &[&str] = &[
    "ByteArrayInputStream",
    "ByteArrayOutputStream",
    "StringReader",
    "StringWriter",
    "CharArrayReader",
    "CharArrayWriter",
    "StringBufferInputStream",
];

/// Where each segment of a dotted name ends, from the first.
fn segment_ends(name: &Syn, ends: &mut Vec<Position>) {
    match name.kind.as_str() {
        "scoped_identifier" => {
            if let Some(scope) = name.child("scope") {
                segment_ends(scope, ends);
            }
            if let Some(last) = name.child("name") {
                ends.push(last.end);
            }
        }
        _ => ends.push(name.end),
    }
}

/// What a library declaration's `@Deprecated` says: the version it is
/// since, and whether it is marked for removal.
fn deprecation_of(declaration: &Syn) -> (Option<String>, bool) {
    let annotation = declaration.first("modifiers").and_then(|modifiers| {
        modifiers.children.iter().find(|modifier| {
            modifier.kind == "annotation"
                && modifier.child("name").is_some_and(|name| {
                    matches!(name.text.as_str(), "Deprecated" | "java.lang.Deprecated")
                })
        })
    });
    let Some(annotation) = annotation else {
        return (None, false);
    };
    let text = collapse(&annotation.text);
    let since = text
        .split("since=\"")
        .nth(1)
        .and_then(|after| after.split('"').next())
        .map(str::to_owned);
    (since, text.contains("forRemoval=true"))
}

/// The message for using a deprecated type: a library's (read from its
/// class file by Eclipse) names its version and whether it is to go.
fn type_deprecation_message(simple: &str, library: &Found<'_>) -> String {
    if !library.file.library {
        return format!("The type {simple} is deprecated");
    }
    match deprecation_of(library.node) {
        (Some(since), true) => {
            format!(
                "The type {simple} has been deprecated since version {since} and marked for removal"
            )
        }
        (None, true) => format!("The type {simple} has been deprecated and marked for removal"),
        (Some(since), false) => format!("The type {simple} is deprecated since version {since}"),
        (None, false) => format!("The type {simple} is deprecated"),
    }
}

/// The version a library declaration says it is deprecated since:
/// `@Deprecated(since = "20")`, unless it is also marked for removal (said
/// otherwise).
fn deprecated_since(declaration: &Syn) -> Option<String> {
    let modifiers = declaration.first("modifiers")?;
    let annotation = modifiers.children.iter().find(|modifier| {
        modifier.kind == "annotation"
            && modifier.child("name").is_some_and(|name| {
                matches!(name.text.as_str(), "Deprecated" | "java.lang.Deprecated")
            })
    })?;
    let text = collapse(&annotation.text);
    if text.contains("forRemoval=true") {
        return None;
    }
    let after = text.split("since=\"").nth(1)?;
    Some(after.split('"').next()?.to_string())
}

/// Whether a declaration's `@Deprecated` says `forRemoval = true`.
fn modifiers_text_has_removal(declaration: &Syn) -> bool {
    declaration
        .first("modifiers")
        .is_some_and(|modifiers| collapse(&modifiers.text).contains("forRemoval=true"))
}

/// The types a `throws` clause lists.
fn throws_types(throws: &Syn) -> Vec<Type> {
    throws
        .children
        .iter()
        .filter(|child| !matches!(child.kind.as_str(), "throws" | ","))
        .map(type_of_node)
        .collect()
}

fn catch_type_nodes(clause: &Syn) -> Vec<&Syn> {
    clause
        .walk()
        .into_iter()
        .filter(|node| node.kind == "catch_type")
        .flat_map(|catch_type| catch_type.children.iter().filter(|child| child.kind != "|"))
        .collect()
}

fn catch_types(clause: &Syn) -> Vec<Type> {
    catch_type_nodes(clause)
        .into_iter()
        .map(type_of_node)
        .collect()
}

/// A declaration's type parameters with their first bound.
fn type_parameter_bounds(declaration: &Syn) -> Vec<(String, Option<Type>)> {
    let Some(parameters) = declaration.child("type_parameters") else {
        return Vec::new();
    };
    parameters
        .all("type_parameter")
        .filter_map(|parameter| {
            let name = parameter.first("type_identifier")?.text.clone();
            let bound = parameter
                .first("type_bound")
                .and_then(|bound| {
                    bound
                        .children
                        .iter()
                        .find(|child| child.kind != "extends" && child.kind != "&")
                })
                .map(type_of_node);
            Some((name, bound))
        })
        .collect()
}

fn collapse(text: &str) -> String {
    text.split_whitespace().collect()
}

#[cfg(test)]
mod timing {
    use std::sync::Arc;
    use std::time::Instant;

    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::indexer::library::Libraries;
    use crate::language::Language;

    /// How long the rules take over large files, beside the checks that
    /// were there before them: run by hand.
    #[test]
    #[ignore = "a timing, run by hand"]
    fn rules_over_large_files() {
        let directory = tempfile::tempdir().unwrap();
        let lib = directory.path().join("jdk").join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let zip = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("src/integrationtest/jdk/25/lib/src.zip");
        std::fs::copy(&zip, lib.join("src.zip")).unwrap();
        let mut indexer = Indexer::new();
        indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("sources")));
        indexer.libraries.replace(&[lib.join("src.zip")]);
        let mut archive = zip::ZipArchive::new(std::fs::File::open(&zip).unwrap()).unwrap();
        let mut uris = Vec::new();
        for entry in [
            "java.base/java/util/ArrayList.java",
            "java.base/java/lang/String.java",
            "java.base/java/util/stream/Collectors.java",
        ] {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut archive.by_name(entry).unwrap(), &mut text).unwrap();
            let text = text.replacen("package java.", "package work.", 1);
            let uri = Url::parse(&format!(
                "file:///work/{}",
                entry.rsplit('/').next().unwrap()
            ))
            .unwrap();
            indexer.open(uri.clone(), text, Language::Java);
            uris.push(uri);
        }
        for uri in &uris {
            let snapshot = indexer.snapshot();
            let file = snapshot.file(uri).unwrap();
            let lines = file.text.lines().count();
            let started = Instant::now();
            let before =
                snapshot.type_reports(file).len() + snapshot.inapplicable_calls(file).len();
            let existing = started.elapsed();
            let started = Instant::now();
            let reports = snapshot.rule_reports(file);
            let new = started.elapsed();
            let rules = reports.len();
            if std::env::var("SHOW").is_ok() {
                for report in &reports {
                    eprintln!(
                        "  {}:{} {}",
                        report.finding.at.line + 1,
                        report.finding.at.column,
                        report.finding.message
                    );
                }
            }
            eprintln!(
                "{} ({lines} lines): existing checks {existing:?} ({before}), rules {new:?} ({rules})",
                uri.path()
            );
        }
    }

    /// What the rules say of every Java file below `RULES_TREE` (a project
    /// that compiles, so every error is the rules' own): run by hand.
    #[test]
    #[ignore = "reads a project on this machine, run by hand"]
    fn rules_over_a_project() {
        let Ok(root) = std::env::var("RULES_TREE") else {
            return;
        };
        let directory = tempfile::tempdir().unwrap();
        let lib = directory.path().join("jdk").join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        let zip = std::env::var("RULES_JDK_ZIP").map_or_else(
            |_| {
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("src/integrationtest/jdk/25/lib/src.zip")
            },
            std::path::PathBuf::from,
        );
        std::fs::copy(&zip, lib.join("src.zip")).unwrap();
        let mut indexer = Indexer::new();
        indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("sources")));
        indexer.libraries.replace(&[lib.join("src.zip")]);
        let mut uris = Vec::new();
        let mut pending = vec![std::path::PathBuf::from(root)];
        while let Some(at) = pending.pop() {
            for entry in std::fs::read_dir(&at).unwrap().flatten() {
                let path = entry.path();
                if path.is_dir() {
                    pending.push(path);
                } else if path
                    .extension()
                    .is_some_and(|extension| extension == "java")
                {
                    let uri = Url::from_file_path(&path).unwrap();
                    indexer.open(
                        uri.clone(),
                        std::fs::read_to_string(&path).unwrap(),
                        Language::Java,
                    );
                    uris.push(uri);
                }
            }
        }
        let snapshot = indexer.snapshot();
        let started = Instant::now();
        for uri in &uris {
            let file = snapshot.file(uri).unwrap();
            for report in snapshot
                .rule_reports(file)
                .into_iter()
                .chain(snapshot.type_reports(file))
            {
                eprintln!(
                    "{}:{}  {:?} {}",
                    uri.path(),
                    report.finding.at.line + 1,
                    report.level,
                    report.finding.message
                );
            }
        }
        eprintln!("{} files in {:?}", uris.len(), started.elapsed());
    }
}

#[cfg(test)]
mod parameter_types_in_their_own_file {
    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;

    /// `Traversor.traverse(Node)` takes the `Node` its own file imports;
    /// the caller imports another `Node`, and passes an `Element` of the
    /// first one.
    #[test]
    fn a_parameter_is_the_type_its_own_file_names() {
        let indexer = Indexer::new();
        let files = [
            (
                "file:///work/a/Node.java",
                "package a;\npublic class Node {}\n",
            ),
            (
                "file:///work/a/Element.java",
                "package a;\npublic class Element extends Node {}\n",
            ),
            (
                "file:///work/b/Node.java",
                "package b;\npublic class Node {}\n",
            ),
            (
                "file:///work/a/Traversor.java",
                "package a;\npublic class Traversor {\n  public static void traverse(Node root) {}\n}\n",
            ),
            (
                "file:///work/b/Caller.java",
                "package b;\nimport a.Element;\nimport a.Traversor;\nclass Caller {\n  void run(Element e) {\n    Traversor.traverse(e);\n  }\n}\n",
            ),
        ];
        for (uri, text) in files {
            indexer.open(Url::parse(uri).unwrap(), text.to_owned(), Language::Java);
        }
        let snapshot = indexer.snapshot();
        let file = snapshot
            .file(&Url::parse("file:///work/b/Caller.java").unwrap())
            .unwrap();
        let messages: Vec<String> = snapshot
            .rule_reports(file)
            .into_iter()
            .map(|report| report.finding.message)
            .collect();
        assert!(
            messages
                .iter()
                .all(|message| !message.contains("not applicable")),
            "{messages:?}"
        );
    }

    /// `Box<Foo>.put(T)`: `T` is `Foo` as the *caller's* file writes it,
    /// while another `Foo` lives in the package of `Box`.
    fn messages_of(caller: &str) -> Vec<String> {
        let indexer = Indexer::new();
        let files = [
            (
                "file:///work/a/Box.java",
                "package a;\npublic class Box<T> {\n  public void put(T t) {}\n}\n".to_owned(),
            ),
            (
                "file:///work/a/Foo.java",
                "package a;\npublic class Foo {}\n".to_owned(),
            ),
            (
                "file:///work/b/Foo.java",
                "package b;\npublic class Foo {}\n".to_owned(),
            ),
            ("file:///work/b/Caller.java", caller.to_owned()),
        ];
        for (uri, text) in files {
            indexer.open(Url::parse(uri).unwrap(), text, Language::Java);
        }
        let snapshot = indexer.snapshot();
        let file = snapshot
            .file(&Url::parse("file:///work/b/Caller.java").unwrap())
            .unwrap();
        snapshot
            .rule_reports(file)
            .into_iter()
            .map(|report| report.finding.message)
            .collect()
    }

    #[test]
    fn a_type_variable_bound_by_the_caller_is_the_callers_type() {
        let header = "package b;\nimport a.Box;\nclass Caller {\n  void m(Box<Foo> box) {\n";
        let fits = messages_of(&format!("{header}    box.put(new Foo());\n  }}\n}}\n"));
        assert!(
            fits.iter()
                .all(|message| !message.contains("not applicable")),
            "{fits:?}"
        );
    }
}
