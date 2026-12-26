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
                let returned = self.type_of_expression(expression, file)?;
                if method.file.language != crate::language::Language::Kotlin {
                    returned
                } else {
                    // Java sees a Kotlin result as it compiles: `Int` is
                    // `int`. A type with no such form is not certain.
                    if returned.dimensions > 0 || returned.name == "Unit" {
                        return None;
                    }
                    let java = super::checks::java_type_of_kotlin(&returned.written());
                    if java.is_empty() {
                        return None;
                    }
                    named(&java)
                }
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
            self.enclosing_rules(file, node, ancestors, &mut reports);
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
}

mod calls;
mod deprecations;
mod exceptions;
mod hierarchy;
mod names;
mod values;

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
pub(super) fn type_parameter_bounds(declaration: &Syn) -> Vec<(String, Option<Type>)> {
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
