//! What a completion item shows and writes, as jdtls fills it in: its
//! kind, the description beside its label (a member's type, a type's
//! package), its detail (`Printer.print(String text) : void`), what it
//! inserts and the import it adds.
//!
//! A member is described where it is offered, from its declaration. A type
//! is offered by its qualified name and described only once the list is
//! cut to the proposals sent ([`describe_type`]): an empty prefix offers
//! hundreds of them, and reading each one's declaration would cost more
//! than the whole answer.

use crate::feature::semantic::{
    FileView, Found, Snapshot, Type, imports, is_type_declaration, members_of, parameters, path_to,
};
use crate::feature::Parameter;
use crate::parser::{Position, Syn};

/// The kind a client shows an item with (LSP's `CompletionItemKind`), as
/// jdtls picks it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ItemKind {
    #[default]
    Text,
    Method,
    Constructor,
    Field,
    Constant,
    EnumMember,
    Variable,
    Class,
    Interface,
    Enum,
    Struct,
    Module,
    Keyword,
    Snippet,
}

/// What an item shows beside its name, and what it writes.
#[derive(Clone, Debug, Default)]
pub struct Shown {
    pub kind: Option<ItemKind>,
    /// Beside the label: a member's type, a type's package.
    pub description: Option<String>,
    /// `Printer.print(String text) : void`, `java.util.List`.
    pub detail: Option<String>,
    pub documentation: Option<String>,
    /// The import choosing the item adds.
    pub import: Option<String>,
    /// [`Shown::import`] is sent as two edits, as jdtls's postfix
    /// templates send it.
    pub import_twice: bool,
    /// What it writes, where that is not the name (or the call).
    pub insert: Option<String>,
    /// Whether [`Shown::insert`] is a snippet.
    pub snippet: bool,
    /// A method returning `void`: its call ends the statement.
    pub void: bool,
    /// The label, where it is not the name (`Shapes<T>`).
    pub label: Option<String>,
    pub deprecated: bool,
    /// Where the text the item replaces starts, where that is before the
    /// name typed (a qualified name being written).
    pub replaces: Option<Position>,
    /// Choosing it adds no import (it is the import being written).
    pub no_import: bool,
    /// Where the text it replaces ends, where that is past the cursor
    /// (the `)` of `new Runnable(|)`).
    pub replaces_to: Option<Position>,
    /// What choosing it inserts ends at the cursor, though what it replaces
    /// goes on to [`Shown::replaces_to`] (an anonymous class of a class
    /// whose constructor takes arguments).
    pub inserts_to_cursor: bool,
    /// Where the call statement it is written in ends, past its `;`
    /// (`x().a|(node);`), which jdtls replaces whole from the name's start.
    pub call_ends: Option<Position>,
    /// A template jdtls sends whole in the list, documentation, filter and
    /// insert text and all, rather than filling it in on resolve (a type's
    /// template).
    pub listed_whole: bool,
    /// The type of the receiver the member is of, where the file names it
    /// without importing it: where its name is written (start, end), the
    /// type's qualified name, and whether the declaration gives it
    /// type arguments. Choosing the member imports the type.
    pub receiver_type: Option<(Position, Position, String, bool)>,
    /// What choosing it rewrites of that name ([`Shown::receiver_type`]
    /// worked out): where, and with what.
    pub receiver_edit: Option<(Position, Position, String)>,
}

/// A type as jdtls's labels write it: the name of its declaration, nested
/// in the types around it but without its package, and its type arguments
/// fully qualified — `List<java.lang.String>`, `Foo.Stream[]`.
pub fn jdt_type(snapshot: &Snapshot, from: &FileView, written: &Type) -> String {
    let arguments = arguments_qualified(snapshot, from, written);
    let name = match snapshot.of_type(written, from) {
        Some(found) if is_type_declaration(found.node) => {
            let qualified = snapshot.qualified_type_name(found.file, found.node);
            match snapshot.package(found.file) {
                Some(package) if !package.is_empty() => qualified
                    .strip_prefix(&format!("{package}."))
                    .unwrap_or(&qualified)
                    .to_owned(),
                _ => qualified,
            }
        }
        _ => written.name.clone(),
    };
    format!(
        "{}{name}{arguments}{}",
        written.wildcard.unwrap_or_default(),
        "[]".repeat(written.dimensions)
    )
}

/// A type with its package and every type argument qualified:
/// `java.util.List<java.lang.String>`.
pub fn qualified(snapshot: &Snapshot, from: &FileView, written: &Type) -> String {
    let name = match snapshot.of_type(written, from) {
        Some(found) if is_type_declaration(found.node) => {
            snapshot.qualified_type_name(found.file, found.node)
        }
        _ => written.name.clone(),
    };
    format!(
        "{}{name}{}{}",
        written.wildcard.unwrap_or_default(),
        arguments_qualified(snapshot, from, written),
        "[]".repeat(written.dimensions)
    )
}

fn arguments_qualified(snapshot: &Snapshot, from: &FileView, written: &Type) -> String {
    if written.arguments.is_empty() {
        return String::new();
    }
    let inner: Vec<String> = written
        .arguments
        .iter()
        .map(|argument| qualified(snapshot, from, argument))
        .collect();
    format!("<{}>", inner.join(","))
}

/// Whether `member` says `word` among its modifiers.
fn says(member: &Syn, word: &str) -> bool {
    member.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .text
            .split_whitespace()
            .any(|written| written == word)
    })
}

/// The name of the type that declares a member, as a detail starts:
/// `Shapes`, or `Shapes<T>` with its type parameters for a field.
fn owner_name(owner: &Found<'_>, with_parameters: bool) -> String {
    // A Kotlin companion is the class's field `Circle.Companion` to Java.
    if owner.node.kind == "companion_object" {
        let path = crate::feature::semantic::path_to(&owner.file.tree, owner.node.start);
        let outer = path
            .iter()
            .rev()
            .find(|node| node.start != owner.node.start && node.child("name").is_some())
            .and_then(|node| node.child("name"));
        let named = owner
            .node
            .first("identifier")
            .map_or("Companion", |name| name.text.as_str());
        return match outer {
            Some(outer) => format!("{}.{named}", outer.text),
            None => named.to_owned(),
        };
    }
    let parameters = owner
        .node
        .child("type_parameters")
        .filter(|_| with_parameters)
        .map(|written| type_parameter_names(&written.text))
        .unwrap_or_default();
    format!("{}{parameters}", owner.name.text)
}

/// The owner of a field as its detail starts: the type with the arguments
/// its receiver binds (`AbstractBag<java.lang.String>`), else its own
/// parameters.
fn field_owner(snapshot: &Snapshot, from: &FileView, owner: &Found<'_>) -> String {
    let declared = owner
        .node
        .child("type_parameters")
        .map(|written| type_parameter_names(&written.text))
        .unwrap_or_default();
    let names: Vec<&str> = declared
        .trim_matches(['<', '>'])
        .split(',')
        .filter(|name| !name.is_empty())
        .collect();
    let arguments: Option<Vec<String>> = names
        .iter()
        .map(|name| {
            owner
                .bindings
                .get(*name)
                .map(|bound| qualified(snapshot, from, bound))
        })
        .collect();
    // jdtls names the types a member type is nested in before it
    // (`HttpConnection.Request.body`); a method's detail does not.
    let qualified = snapshot.qualified_type_name(owner.file, owner.node);
    let within = snapshot
        .package(owner.file)
        .and_then(|package| {
            qualified
                .strip_prefix(&format!("{package}."))
                .map(str::to_owned)
        })
        .unwrap_or(qualified);
    let enclosing = within
        .strip_suffix(owner.name.text.as_str())
        .unwrap_or_default();
    let owner_written = match arguments {
        Some(arguments) if !arguments.is_empty() => {
            format!("{}<{}>", owner.name.text, arguments.join(","))
        }
        _ => owner_name(owner, true),
    };
    format!("{enclosing}{owner_written}")
}

/// `<K, V>` of `<K extends Comparable<K>, V>`, written as JDT does.
pub fn type_parameter_names(declared: &str) -> String {
    let inner = declared
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    let mut names = Vec::new();
    let mut depth = 0;
    let mut current = String::new();
    for character in inner.chars() {
        match character {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                names.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(character);
    }
    names.push(current);
    let names: Vec<&str> = names
        .iter()
        .filter_map(|name| name.split_whitespace().next())
        .collect();
    format!("<{}>", names.join(","))
}

/// A field, constant or enum constant `member` of `owner`, offered in
/// `from`.
pub fn field(snapshot: &Snapshot, from: &FileView, owner: &Found<'_>, member: &Found<'_>) -> Shown {
    let node = member.node;
    let kind = if node.kind == "enum_constant" {
        ItemKind::EnumMember
    } else if node.kind == "constant_declaration" || (says(node, "static") && says(node, "final")) {
        ItemKind::Constant
    } else {
        ItemKind::Field
    };
    let written = snapshot.type_of_declaration(member);
    let description = written
        .as_ref()
        .map(|written| jdt_type(snapshot, from, written));
    // jdtls shows a constant's Javadoc and, under it, the value it is
    // initialized with, where that is a literal.
    let value = (kind == ItemKind::Constant)
        .then(|| constant_value(member))
        .flatten()
        .map(|value| format!("Value: {}", evaluated_integer(&value).unwrap_or(value)));
    // jdtls-compat quirk: a field with no Javadoc of its own takes the
    // Javadoc of the method of its name without parameters that its type
    // declares (`cookies` field, `cookies()` method), not a setter's.
    let javadoc = snapshot.javadoc_summary_of(member).or_else(|| {
        let (method, named) = members_of(owner.node).into_iter().find(|(method, named)| {
            method.kind == "method_declaration"
                && named.text == member.name.text
                && crate::feature::semantic::parameters_of(method).is_empty()
        })?;
        snapshot.javadoc_summary_of(&Found {
            file: owner.file,
            node: method,
            name: named,
            bindings: owner.bindings.clone(),
        })
    });
    let documentation = match (javadoc, value) {
        (Some(javadoc), Some(value)) => Some(format!("{javadoc}\n\n{value}")),
        (javadoc, value) => javadoc.or(value),
    };
    Shown {
        kind: Some(kind),
        detail: description.as_ref().map(|shown| {
            format!(
                "{}.{} : {shown}",
                field_owner(snapshot, from, owner),
                member.name.text
            )
        }),
        description,
        documentation,
        ..Shown::default()
    }
}

/// An integer literal in hexadecimal, binary or octal as the decimal
/// number it is, as the compiler's constant says it.
fn evaluated_integer(literal: &str) -> Option<String> {
    let digits: String = literal
        .chars()
        .filter(|character| *character != '_')
        .collect();
    let digits = digits.trim_end_matches(['l', 'L']);
    let (radix, body) = if let Some(body) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        (16, body)
    } else if let Some(body) = digits
        .strip_prefix("0b")
        .or_else(|| digits.strip_prefix("0B"))
    {
        (2, body)
    } else if digits.len() > 1
        && digits.starts_with('0')
        && digits.chars().all(|c| c.is_ascii_digit())
    {
        (8, &digits[1..])
    } else {
        return None;
    };
    let wide = literal.ends_with(['l', 'L']);
    let value = u64::from_str_radix(body, radix).ok()?;
    Some(if wide {
        (value as i64).to_string()
    } else {
        (value as u32 as i32).to_string()
    })
}

/// The literal a constant is initialized with, as written.
fn constant_value(member: &Found<'_>) -> Option<String> {
    let declarator = member.node.children.iter().find(|child| {
        child.kind == "variable_declarator"
            && child
                .child("name")
                .is_some_and(|named| named.text == member.name.text)
    })?;
    let mut value = declarator.child("value")?;
    // `-1` is a unary minus on a literal in the tree.
    let negative = value.kind == "unary_expression"
        && value.child("operator").is_some_and(|sign| sign.text == "-");
    if negative {
        value = value.child("operand")?;
        if !matches!(
            value.kind.as_str(),
            "decimal_integer_literal"
                | "hex_integer_literal"
                | "octal_integer_literal"
                | "binary_integer_literal"
                | "decimal_floating_point_literal"
                | "hex_floating_point_literal"
        ) {
            return None;
        }
        return Some(format!("-{}", value.text));
    }
    value
        .kind
        .ends_with("literal")
        .then(|| value.text.clone())
        .or_else(|| matches!(value.kind.as_str(), "true" | "false").then(|| value.text.clone()))
}

/// A method `member` of `owner`: its parameters as the label shows them
/// and their names, with the rest of what the item shows.
pub fn method(
    snapshot: &Snapshot,
    owner: &Found<'_>,
    member: &Found<'_>,
    written: &[String],
) -> (Shown, Vec<String>) {
    let names: Vec<String> = parameters(member.node, &member.bindings)
        .into_iter()
        .map(|parameter| parameter.name)
        .collect();
    // JDT writes a return type's arguments without spaces too.
    let returns = snapshot
        .return_written(member)
        .map(|returns| crate::feature::signature::jdt_written(&returns));
    let detail = format!(
        "{}.{}({}){}",
        owner_name(owner, false),
        member.name.text,
        written.join(", "),
        returns
            .as_ref()
            .map(|returns| format!(" : {returns}"))
            .unwrap_or_default()
    );
    let shown = Shown {
        kind: Some(ItemKind::Method),
        description: returns.clone(),
        detail: Some(detail),
        documentation: snapshot
            .javadoc_summary_of(member)
            .filter(|_| !snapshot.has_member_type_qualified_parameter(member)),
        void: returns.as_deref() == Some("void"),
        ..Shown::default()
    };
    (shown, names)
}

/// The accessor a record component `member` of `owner` has: what jdtls
/// offers by the component's name outside a body of its own.
pub fn accessor(snapshot: &Snapshot, owner: &Found<'_>, member: &Found<'_>) -> Shown {
    let returns = snapshot
        .type_of_declaration(member)
        .map(|written| written.written());
    Shown {
        kind: Some(ItemKind::Method),
        detail: Some(format!(
            "{}.{}(){}",
            owner_name(owner, false),
            member.name.text,
            returns
                .as_ref()
                .map(|returns| format!(" : {returns}"))
                .unwrap_or_default()
        )),
        description: returns,
        ..Shown::default()
    }
}

/// A Kotlin function as Java calls it ([`jvm_method`]).
pub struct JvmMethod {
    /// Each parameter as the label writes it: `double by`.
    pub parameters: Vec<String>,
    pub shown: Shown,
    /// The parameter names.
    pub names: Vec<String>,
    /// The JVM return type where it is not written as for a Java method
    /// (`double` of `Double`, `void` of no type and a block body); none
    /// otherwise.
    pub returns: Option<String>,
}

/// A Kotlin function `member` of `owner` as Java calls it: its parameter
/// and return types are the JVM's where Kotlin names them its own way
/// (`Double` is `double`, `Int?` is `Integer`, `Unit` is `void`), others as
/// [`method`] writes them, and a function that writes no return type and
/// has a block body, or no body, returns `void`.
pub fn jvm_method(
    snapshot: &Snapshot,
    from: &FileView,
    owner: &Found<'_>,
    member: &Found<'_>,
) -> JvmMethod {
    let language = crate::feature::features(from.language);
    // `parameters` reads them from `parameters_of`, in its order.
    let written: Vec<Parameter> = parameters(member.node, &member.bindings);
    let parameters: Vec<String> = written
        .into_iter()
        .zip(crate::feature::semantic::parameters_of(member.node))
        .map(|(mut parameter, node)| {
            let jvm = (node.kind == "formal_parameter")
                .then(|| {
                    let found = Found {
                        file: member.file,
                        node,
                        name: node.child("name")?,
                        bindings: member.bindings.clone(),
                    };
                    jvm_mapped(&found, &snapshot.type_of_declaration(&found)?)
                })
                .flatten();
            if let Some(jvm) = jvm {
                jvm.clone_into(&mut parameter.written);
            }
            language.parameter(&parameter)
        })
        .collect();
    let (mut shown, names) = method(snapshot, owner, member, &parameters);
    let returns = match snapshot.type_of_declaration(member) {
        Some(written) => jvm_mapped(member, &written).map(str::to_owned),
        // A block body, or none (`fun draw()` of an interface), returns
        // nothing; an expression body returns what its value is.
        None => member
            .node
            .child("body")
            .is_none_or(|body| body.text.trim_start().starts_with('{'))
            .then(|| "void".to_owned()),
    };
    // Another type is written as for a Java method.
    if let Some(returns) = &returns {
        shown.detail = Some(format!(
            "{}.{}({}) : {returns}",
            owner_name(owner, false),
            member.name.text,
            parameters.join(", "),
        ));
        shown.description = Some(returns.clone());
        shown.void = returns == "void";
    }
    JvmMethod {
        parameters,
        shown,
        names,
        returns,
    }
}

/// A Kotlin property's type as Java writes it: `Int` is `int`, and
/// `Int?` is `Integer`. The same for a function's return type or a
/// parameter's type.
pub fn jvm_property_type(snapshot: &Snapshot, from: &FileView, member: &Found<'_>) -> Option<String> {
    let written = snapshot.type_of_declaration(member)?;
    Some(match jvm_mapped(member, &written) {
        Some(jvm) => jvm.to_owned(),
        None => jdt_type(snapshot, from, &written),
    })
}

/// The Java type of `written`, the type `member` declares, where Kotlin
/// has a name of its own for it ([`crate::interop::jvm_type_of_kotlin`]):
/// `Int` is `int`, `Int?` `Integer`, `Unit` `void`.
fn jvm_mapped(member: &Found<'_>, written: &Type) -> Option<&'static str> {
    let nullable = member.node.child("type").is_some_and(|node| {
        let next = Position {
            line: node.end.line,
            column: node.end.column + 1,
        };
        member.file.text_between(node.end, next) == "?"
    });
    if written.dimensions > 0 || !written.arguments.is_empty() {
        return None;
    }
    crate::interop::jvm_type_of_kotlin(&written.name, nullable)
}

/// A Kotlin property `member` of `owner` that Java reads as a field,
/// whose type is `written` (see [`jvm_property_type`]).
pub fn jvm_field(
    snapshot: &Snapshot,
    from: &FileView,
    owner: &Found<'_>,
    member: &Found<'_>,
    written: String,
) -> Shown {
    let mut shown = field(snapshot, from, owner, member);
    shown.detail = Some(format!(
        "{}.{} : {written}",
        field_owner(snapshot, from, owner),
        member.name.text
    ));
    shown.description = Some(written);
    shown
}

/// A getter or setter Java calls for a Kotlin property of `owner`.
pub fn jvm_accessor(
    snapshot: &Snapshot,
    owner: &Found<'_>,
    property: &Found<'_>,
    name: &str,
    parameters: &[String],
    returns: &str,
) -> Shown {
    Shown {
        kind: Some(ItemKind::Method),
        description: Some(returns.to_owned()),
        detail: Some(format!(
            "{}.{name}({}) : {returns}",
            owner_name(owner, false),
            parameters.join(", ")
        )),
        documentation: snapshot.javadoc_summary_of(property),
        void: returns == "void",
        ..Shown::default()
    }
}

/// A package, as jdtls shows one: `com.demo · (package)`.
pub fn package(name: &str) -> Shown {
    Shown {
        kind: Some(ItemKind::Module),
        description: Some("(package)".to_owned()),
        detail: Some(format!("(package) {name}")),
        ..Shown::default()
    }
}

/// A local variable or parameter.
pub fn variable(snapshot: &Snapshot, from: &FileView, found: &Found<'_>) -> Shown {
    Shown {
        kind: Some(ItemKind::Variable),
        description: snapshot
            .type_of_declaration(found)
            .map(|written| jdt_type(snapshot, from, &written)),
        ..Shown::default()
    }
}

/// The kind of item a type declaration is.
pub fn type_kind(declaration: &Syn) -> ItemKind {
    match declaration.kind.as_str() {
        "interface_declaration" | "annotation_type_declaration" => ItemKind::Interface,
        "enum_declaration" => ItemKind::Enum,
        "record_declaration" => ItemKind::Struct,
        _ => ItemKind::Class,
    }
}

/// A type named `qualified`, offered in `from`: its label (with its type
/// parameters, and the generic types around an inner class), its package
/// or the type it is nested in, its qualified name, and the import naming
/// it adds where the file cannot name it yet. `None` where nothing of that
/// name is found; the item then shows the name alone.
///
/// A generic type is written with its type parameters (`Shapes<T>`) only
/// where the cursor `at` is inside it, where jdtls reads the name as the
/// type itself rather than as its raw type.
pub fn describe_type(
    snapshot: &Snapshot,
    from: &FileView,
    qualified: &str,
    at: Position,
) -> Option<Shown> {
    let found = snapshot.type_named(qualified, from)?;
    if found.node.kind == "type_parameter" {
        return Some(Shown {
            kind: Some(ItemKind::Class),
            detail: Some(found.name.text.clone()),
            ..Shown::default()
        });
    }
    let package = snapshot
        .package(found.file)
        .filter(|package| !package.is_empty());
    // A type Lombok generates is placed at the annotation that asks for
    // it, so its class starts where it does.
    let enclosing: Vec<&Syn> = path_to(&found.file.tree, found.node.start)
        .into_iter()
        .filter(|node| {
            let around = node.start < found.node.start
                || (found.node.is_generated() && node.start == found.node.start);
            around && !std::ptr::eq(*node, found.node) && is_type_declaration(node)
        })
        .collect();
    let inside = |node: &Syn| found.file.uri == from.uri && node.start <= at && at <= node.end;
    let own_parameters = found
        .node
        .child("type_parameters")
        .filter(|_| inside(found.node))
        .map(|written| type_parameter_names(&written.text))
        .unwrap_or_default();
    let is_inner = !enclosing.is_empty()
        && found.node.kind == "class_declaration"
        && !says(found.node, "static")
        && enclosing
            .last()
            .is_some_and(|outer| outer.kind == "class_declaration");
    let generic_outer = is_inner
        && enclosing
            .iter()
            .any(|outer| outer.child("type_parameters").is_some() && inside(outer));
    // The chain of names a qualified name has below its package.
    let chain = |with_parameters: bool| -> Vec<String> {
        enclosing
            .iter()
            .filter_map(|outer| {
                let name = outer.child("name")?.text.clone();
                let parameters = outer
                    .child("type_parameters")
                    .filter(|_| with_parameters)
                    .map(|written| type_parameter_names(&written.text))
                    .unwrap_or_default();
                Some(format!("{name}{parameters}"))
            })
            .collect()
    };
    let simple = format!("{}{own_parameters}", found.name.text);
    let (label, description) = if generic_outer {
        let mut names = chain(true);
        names.push(simple.clone());
        (names.join("."), package.clone())
    } else if enclosing.is_empty() {
        (simple.clone(), package.clone())
    } else {
        let mut names: Vec<String> = package.iter().cloned().collect();
        names.extend(chain(false));
        (simple.clone(), Some(names.join(".")))
    };
    let detail = {
        let mut names: Vec<String> = package.iter().cloned().collect();
        names.extend(chain(generic_outer));
        names.push(simple);
        names.join(".")
    };
    let qualified_name = snapshot.qualified_type_name(found.file, found.node);
    // A type the file cannot name by its simple name (another type of that
    // name is imported) is written qualified, and imports nothing.
    let hidden = imports(from).into_iter().any(|import| {
        !import.wildcard
            && !import.is_static
            && import.last_segment() == found.name.text
            && import.name != qualified_name
    });
    let import = (!hidden
        && needs_import(
            snapshot,
            from,
            &found,
            package.as_deref(),
            enclosing.is_empty(),
        ))
    .then(|| format!("import {qualified_name};\n"));
    let insert = hidden.then(|| qualified_name.clone());
    Some(Shown {
        kind: Some(type_kind(found.node)),
        label: Some(label),
        description,
        detail: Some(detail),
        import,
        insert,
        documentation: snapshot.javadoc_summary_of(&found).or_else(|| {
            snapshot
                .jdk_counterpart(&found)
                .and_then(|jdk| snapshot.javadoc_summary_of(&jdk))
        }),
        deprecated: deprecated(found.node),
        ..Shown::default()
    })
}

/// Whether naming a top-level type `found` in `from` needs an import: it
/// is in another package that is not `java.lang`, and nothing imports it
/// by name or its package on demand.
fn needs_import(
    snapshot: &Snapshot,
    from: &FileView,
    found: &Found<'_>,
    package: Option<&str>,
    top_level: bool,
) -> bool {
    let Some(package) = package else {
        return false;
    };
    if !top_level || package == "java.lang" || snapshot.package(from).as_deref() == Some(package) {
        return false;
    }
    let qualified = format!("{package}.{}", found.name.text);
    !imports(from).into_iter().any(|import| {
        (!import.is_static && import.wildcard && import.name == package)
            || (!import.wildcard && import.name == qualified)
    })
}

/// Whether a declaration is marked deprecated, by annotation or Javadoc.
pub fn deprecated(node: &Syn) -> bool {
    node.first("modifiers")
        .is_some_and(|modifiers| modifiers.text.contains("@Deprecated"))
}
