//! What hover shows of a Java declaration a Kotlin file uses, as the Kotlin
//! LSP writes it: where the declaration is from (with a link to it), the
//! Java header, the Javadoc, then the declaration as Kotlin sees it.

use crate::feature::semantic::{Found, Snapshot};
use crate::parser::Syn;

/// The hover of `found`, a Java declaration of the JDK, for a Kotlin file.
/// `None` where the declaration is none of those this writes.
pub(super) fn markup(snapshot: &Snapshot, found: &Found) -> Option<String> {
    let jar = is_jar_source(found.file);
    let home = snapshot
        .libraries()
        .and_then(|libraries| libraries.jdk_home())
        .map(|home| home.to_string_lossy().into_owned());
    // A JDK declaration is read from the JDK's sources; the place of any
    // other library's is its jar.
    let home = match home {
        Some(home) => home,
        None if jar => String::new(),
        None => return None,
    };
    let (java, kotlin, origin) = match found.node.kind.as_str() {
        "method_declaration" => {
            let owner = snapshot.owner_of(found)?;
            let (header, kotlin) = if jar {
                (
                    method_header_in(
                        found.node,
                        &|text| qualified_types(snapshot, found, &owner, text),
                        true,
                    )?,
                    method_kotlin(found.node, &owner)?,
                )
            } else {
                annotated_jdk_method(snapshot, found, &owner)?
            };
            (header, kotlin, owner_origin(snapshot, &owner)?)
        }
        "field_declaration" => {
            let owner = snapshot.owner_of(found)?;
            (
                field_header(found.node, found.name)?,
                field_kotlin(found.node, found.name)?,
                owner_origin(snapshot, &owner)?,
            )
        }
        "class_declaration"
        | "interface_declaration"
        | "enum_declaration"
        | "record_declaration"
        | "annotation_type_declaration" => (
            if jar {
                class_header_in(found.node, &found.name.text, &|text| {
                    qualified_types(snapshot, found, found, text)
                })?
            } else {
                class_header(found.node, &found.name.text)?
            },
            class_kotlin(found.node)?,
            match outer_of(found) {
                Some(owner) => from_class(snapshot, &home, &owner)?,
                None => format!("From package: `{}`", snapshot.package(found.file)?),
            },
        ),
        _ => return None,
    };
    let mut text = format!("{origin}\n```java\n{java}\n```\n");
    if jar && found.node.kind == "method_declaration" {
        text.push_str(&specified_section(snapshot, &home, found));
        text.push_str(&thrown_section(snapshot, &home, found));
    }
    // A library without its sources attached has no Javadoc for the Kotlin LSP
    // to show.
    if !jar && let Some(comment) = snapshot.javadoc_comment(found) {
        let scope = if found.node.kind.ends_with("_declaration")
            && !matches!(
                found.node.kind.as_str(),
                "method_declaration" | "field_declaration"
            )
        {
            Some(found.clone())
        } else {
            snapshot.owner_of(found)
        };
        let doc = javadoc(comment, &|reference| {
            link_of(snapshot, &home, found, scope.as_ref(), reference)
        });
        text.push_str(&format!("\n---\n\n{doc}\n"));
    }
    text.push_str(&format!("````kotlin\n{kotlin}\n````\n"));
    Some(text)
}

/// The header and the Kotlin signature of a JDK method, with what IntelliJ's
/// external annotations say of it: `@NonNls` and the like on lines above,
/// `@NotNull`/`@Nullable` before the return type, which also makes the
/// Kotlin return type `String` or `String?` where it is `String!`. A method
/// that only returns a field is `@Contract(pure = true)`, which IntelliJ
/// infers from its body.
fn annotated_jdk_method(
    snapshot: &Snapshot,
    found: &Found,
    owner: &Found,
) -> Option<(String, String)> {
    let mut header = method_header(found.node)?;
    let mut kotlin = method_kotlin(found.node, owner)?;
    let parameters: Vec<String> = found
        .node
        .child("parameters")?
        .children
        .iter()
        .filter(|parameter| parameter.kind == "formal_parameter")
        .filter_map(|parameter| Some(parameter.child("type")?.text.clone()))
        .collect();
    let mut annotations = qualified_name(snapshot, owner)
        .and_then(|class| super::jdk_annotations::of_method(&class, &found.name.text, &parameters))
        .unwrap_or_default();
    if !annotations
        .declaration
        .iter()
        .any(|written| written.starts_with("@Contract"))
        && returns_a_field(found.node, owner.node)
    {
        annotations.declaration.push("@Contract(pure = true)".into());
    }
    if let Some(nullness) = annotations.nullness {
        let returned = collapsed(&found.node.child("type")?.text);
        let at = header.find(&format!("{returned} {}(", found.name.text))?;
        header.insert_str(at, &format!("{nullness} "));
        if kotlin.contains("): ") && kotlin.ends_with('!') {
            kotlin.pop();
            if nullness == "@Nullable" {
                kotlin.push('?');
            }
        }
    }
    for written in annotations.declaration.iter().rev() {
        header.insert_str(0, &format!("{written} \n"));
    }
    Some((header, kotlin))
}

/// Whether a method is `return field;` (or `return this.field;`) of a field
/// the class declares.
fn returns_a_field(method: &Syn, class: &Syn) -> bool {
    let Some(body) = method.child("body") else {
        return false;
    };
    let statements: Vec<&Syn> = body
        .children
        .iter()
        .filter(|child| child.kind.ends_with("statement") || child.kind.ends_with("declaration"))
        .collect();
    let [statement] = statements.as_slice() else {
        return false;
    };
    if statement.kind != "return_statement" {
        return false;
    }
    let returned = statement
        .text
        .trim()
        .trim_start_matches("return")
        .trim()
        .trim_end_matches(';')
        .trim();
    let name = returned.strip_prefix("this.").unwrap_or(returned);
    !name.is_empty()
        && name.chars().all(|c| c.is_alphanumeric() || c == '_')
        && class
            .first("class_body")
            .is_some_and(|body| declares_field(body, name))
}

fn declares_field(body: &Syn, name: &str) -> bool {
    body.children.iter().any(|member| {
        member.kind == "field_declaration"
            && kotlin_fields(member).is_some_and(|fields| fields.iter().any(|(field, _)| field.text == name))
    })
}

/// `**Specified by:**` and a link to the interface method a method of a
/// library implements, and to the interface, as the Kotlin LSP writes them
/// under the Java header.
fn specified_section(snapshot: &Snapshot, home: &str, method: &Found) -> String {
    let Some(specified) = snapshot.specified_by(method) else {
        return String::new();
    };
    let Some(owner) = snapshot.owner_of(&specified) else {
        return String::new();
    };
    let at = |found: &Found| {
        place(
            snapshot,
            home,
            found.file,
            found.name.start.line,
            found.name.start.column,
        )
    };
    let (Some(method_link), Some(owner_link)) = (at(&specified), at(&owner)) else {
        return String::new();
    };
    format!(
        "\n**Specified by:**\n[`{}`]({method_link}) in interface [`{}`]({owner_link})\n",
        specified.name.text, owner.name.text
    )
}

/// `**Throws:**` and a link to each exception a method of a library
/// declares, as the Kotlin LSP writes them under the Java header.
fn thrown_section(snapshot: &Snapshot, home: &str, method: &Found) -> String {
    let Some(throws) = method.node.first("throws") else {
        return String::new();
    };
    let links: Vec<String> = throws
        .text
        .trim_start_matches("throws")
        .split(',')
        .filter_map(|thrown| {
            let name = thrown.trim();
            let class = snapshot.type_named(name.rsplit('.').next()?, method.file)?;
            let link = place(
                snapshot,
                home,
                class.file,
                class.name.start.line,
                class.name.start.column,
            )?;
            Some(format!("[`{}`]({link})", class.name.text))
        })
        .collect();
    if links.is_empty() {
        return String::new();
    }
    format!("\n**Throws:**\n{}\n", links.join("\n\n"))
}

fn from_class(snapshot: &Snapshot, home: &str, owner: &Found) -> Option<String> {
    let mut name = qualified_name(snapshot, owner)?;
    // A generic class with its type parameters: `java.util.Collection<E>`.
    let parameters = crate::feature::semantic::type_parameter_names(owner.node);
    if !parameters.is_empty() {
        name.push_str(&format!("<{}>", parameters.join(", ")));
    }
    let link = place(
        snapshot,
        home,
        owner.file,
        owner.name.start.line,
        owner.name.start.column,
    )?;
    Some(format!("From class: [`{name}`]({link})"))
}

/// The documentation of a Java member a Kotlin completion lists: for a
/// method or a field the class it is from, linked, then its Java header; for
/// a nested class the package it is in, then its header.
pub(super) fn completion_markup(snapshot: &Snapshot, found: &Found) -> Option<String> {
    let (origin, header) = match found.node.kind.as_str() {
        "method_declaration" => (
            owner_origin(snapshot, &snapshot.owner_of(found)?)?,
            method_header(found.node)?,
        ),
        "field_declaration" => (
            owner_origin(snapshot, &snapshot.owner_of(found)?)?,
            field_header(found.node, found.name)?,
        ),
        kind if is_type_declaration(kind) => {
            let mut names = outer_names(found);
            names.push(found.name.text.clone());
            (
                format!("From package: `{}`", snapshot.package(found.file)?),
                class_header(found.node, &names.join("."))?,
            )
        }
        _ => return None,
    };
    Some(format!("{origin}\n```java\n{header}\n```"))
}

/// A Java field as Kotlin shows it: `var x: Int`, `val` for a `final` one.
fn field_kotlin(node: &Syn, name: &Syn) -> Option<String> {
    let keyword = if modifier_words(node).iter().any(|word| word == "final") {
        "val"
    } else {
        "var"
    };
    Some(format!(
        "{keyword} {}: {}",
        name.text,
        kotlin_type(&node.child("type")?.text)
    ))
}

/// `From class: [`com.demo.Checks`](…)`: the class a member is from, linked
/// to where it is written.
fn owner_origin(snapshot: &Snapshot, owner: &Found) -> Option<String> {
    let home = snapshot
        .libraries()
        .and_then(|libraries| libraries.jdk_home())
        .map(|home| home.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A class of the workspace is linked where it is written.
    from_class(snapshot, &home, owner).or_else(|| {
        let name = qualified_name(snapshot, owner)?;
        let json = format!(
            "[\"{}\",{},{}]",
            owner.file.uri, owner.name.start.line, owner.name.start.column
        );
        Some(format!(
            "From class: [`{name}`](command:jetbrains.navigateToLocation?{})",
            encode(&json)
        ))
    })
}

pub(super) fn is_type_declaration(kind: &str) -> bool {
    matches!(
        kind,
        "class_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "record_declaration"
            | "annotation_type_declaration"
    )
}

/// A Java field as a Kotlin completion lists it: each name it declares with
/// its type in Kotlin's platform types (`String!`).
pub(super) fn kotlin_fields(node: &Syn) -> Option<Vec<(&Syn, String)>> {
    let description = kotlin_type(&node.child("type")?.text);
    Some(
        node.all("variable_declarator")
            .filter_map(|declarator| declarator.child("name"))
            .map(|name| (name, description.clone()))
            .collect(),
    )
}

/// The modifiers a Java declaration is written with.
pub(super) fn modifiers_of(node: &Syn) -> Vec<String> {
    modifier_words(node)
}

/// `public static final int LIMIT = 3` for the field `name` of `node`.
fn field_header(node: &Syn, name: &Syn) -> Option<String> {
    let mut words = modifier_words(node);
    words.push(collapsed(&node.child("type")?.text));
    let declarator = node.all("variable_declarator").find(|declarator| {
        declarator
            .child("name")
            .is_some_and(|written| written.start == name.start)
    })?;
    let mut header = format!("{} {}", words.join(" "), name.text);
    if let Some(value) = declarator.child("value") {
        header.push_str(&format!(" = {}", collapsed(&value.text)));
    }
    Some(header)
}

/// A Java method as a Kotlin completion lists it: its name, its parameters
/// (`(path: String!)`), what it returns (`Boolean`) in Kotlin's platform
/// types, and the modifiers it is written with.
///
/// A method of a class file (`class_file`: a library read from its jar) has
/// no parameter names there: the Kotlin LSP calls them `p0`, `p1`, …
pub(super) fn kotlin_view(
    node: &Syn,
    class_file: bool,
) -> Option<(&Syn, String, String, Vec<String>)> {
    let name = node.child("name")?;
    let mut parameters = Vec::new();
    let named = |index: usize, written: &str| {
        if class_file {
            format!("p{index}")
        } else {
            written.to_owned()
        }
    };
    for parameter in &node.child("parameters")?.children {
        match parameter.kind.as_str() {
            "formal_parameter" => parameters.push(format!(
                "{}: {}",
                named(parameters.len(), &parameter.child("name")?.text),
                kotlin_type(&parameter.child("type")?.text)
            )),
            // `String... rest` is `vararg rest: String!`.
            "spread_parameter" => {
                let (written, named_written) = parameter.text.rsplit_once("...")?;
                let written = written
                    .split_whitespace()
                    .filter(|word| !word.starts_with('@') && *word != "final")
                    .collect::<Vec<_>>()
                    .join(" ");
                parameters.push(format!(
                    "vararg {}: {}",
                    named(parameters.len(), named_written.trim()),
                    kotlin_type(&written)
                ));
            }
            _ => {}
        }
    }
    Some((
        name,
        format!("({})", parameters.join(", ")),
        kotlin_type(&node.child("type")?.text),
        modifier_words(node),
    ))
}

/// The type a type is declared in, none for a top-level one.
fn outer_of<'a>(class: &Found<'a>) -> Option<Found<'a>> {
    let path = crate::feature::semantic::path_to(&class.file.tree, class.name.start);
    let declaration = path
        .into_iter()
        .rev()
        .filter(|node| crate::feature::semantic::is_type_declaration(node))
        .find(|node| !std::ptr::eq(*node, class.node))?;
    Some(Found {
        file: class.file,
        node: declaration,
        name: declaration.child("name")?,
        bindings: Default::default(),
    })
}

/// The names of the types `class` is nested in, outermost first.
fn outer_names(class: &Found) -> Vec<String> {
    let mut names = Vec::new();
    let mut current = class.clone();
    while let Some(outer) = outer_of(&current) {
        names.push(outer.name.text.clone());
        current = outer;
    }
    names.reverse();
    names
}

pub(super) fn qualified_name(snapshot: &Snapshot, class: &Found) -> Option<String> {
    let mut names = outer_names(class);
    names.push(class.name.text.clone());
    let package = snapshot.package(class.file)?;
    Some(format!("{package}.{}", names.join(".")))
}

/// Whether `file` is a source of a library jar, not of the JDK.
pub(super) fn is_jar_source(file: &crate::feature::semantic::FileView) -> bool {
    file.library && crate::feature::inlay::jdk_module(&file.uri).is_none()
}

/// The `command:` link that opens `line`:`column` of a JDK source file, or
/// of a file of a library's jar, as the Kotlin LSP writes it: the whole JSON
/// of the command, URL-encoded.
fn place(
    snapshot: &Snapshot,
    home: &str,
    file: &crate::feature::semantic::FileView,
    line: u32,
    column: u32,
) -> Option<String> {
    let target = if let Some(module) = crate::feature::inlay::jdk_module(&file.uri) {
        let segments: Vec<&str> = file.uri.path_segments()?.collect();
        let at = segments.iter().position(|segment| *segment == module)?;
        let inside = segments[at..].join("/");
        format!("jar://{home}/lib/src.zip!/{inside}")
    } else {
        let entry = snapshot.libraries()?.file_at(&file.uri)?;
        format!("jar://{}!/{}", entry.jar.to_string_lossy(), entry.entry)
    };
    let json = format!("[\"{target}\",{line},{column}]");
    Some(format!(
        "command:jetbrains.navigateToLocation?{}",
        encode(&json)
    ))
}

fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' => {
                char::from(byte).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// The link a `{@link reference}` of the Javadoc of `found` makes.
fn link_of(
    snapshot: &Snapshot,
    home: &str,
    found: &Found,
    scope: Option<&Found>,
    reference: &str,
) -> Option<String> {
    let (class, member) = match reference.split_once('#') {
        Some((class, member)) => (class, Some(member)),
        None => (reference, None),
    };
    // `Type##anchor` names a place inside the type's documentation.
    let member = member
        .filter(|member| !member.starts_with('#'))
        .map(|member| member.split('(').next().unwrap_or(member).trim());
    let class = class.trim();
    let class_found = if class.is_empty() {
        scope?.clone()
    } else {
        snapshot.type_named(class.rsplit('.').next()?, found.file)?
    };
    let target = match member {
        None => class_found,
        Some(member) => {
            let mut members = Vec::new();
            snapshot.members_of_named(&class_found, member, &mut members);
            members.into_iter().next()?
        }
    };
    place(
        snapshot,
        home,
        target.file,
        target.name.start.line,
        target.name.start.column,
    )
}

fn collapsed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn modifier_words(node: &Syn) -> Vec<String> {
    node.first("modifiers")
        .map(|modifiers| {
            modifiers
                .children
                .iter()
                .filter(|modifier| !modifier.kind.ends_with("annotation"))
                .map(|modifier| modifier.text.clone())
                .collect()
        })
        .unwrap_or_default()
}

fn method_header(node: &Syn) -> Option<String> {
    method_header_in(node, &|text| collapsed(text), false)
}

/// The header of a method with each written type passed through `written`:
/// a class file has no imports, so its types are written in full, and its
/// parameters one to a line (`stacked`).
fn method_header_in(node: &Syn, written: &dyn Fn(&str) -> String, stacked: bool) -> Option<String> {
    let mut words = modifier_words(node);
    if let Some(parameters) = node.first("type_parameters") {
        words.push(written(&parameters.text));
    }
    words.push(written(&node.child("type")?.text));
    let name = node.child("name")?;
    let parameters = node.child("parameters")?;
    let parameters: Vec<String> = parameters
        .children
        .iter()
        .filter(|parameter| parameter.kind.ends_with("parameter"))
        .map(|parameter| match parameter.child("type") {
            Some(declared) => collapsed(&parameter.text).replacen(
                &collapsed(&declared.text),
                &written(&declared.text),
                1,
            ),
            None => collapsed(&parameter.text),
        })
        .collect();
    let parameters = if stacked && !parameters.is_empty() {
        format!("(\n    {}\n)", parameters.join(",\n    "))
    } else {
        format!("({})", parameters.join(", "))
    };
    // A decompiled signature has `throws` on a line of its own.
    let throws = node
        .first("throws")
        .map(|throws| {
            format!(
                "{}{}",
                if stacked { "\n" } else { " " },
                written(&throws.text)
            )
        })
        .unwrap_or_default();
    Some(format!(
        "{} {}{parameters}{throws}",
        words.join(" "),
        name.text
    ))
}

/// The header of a type, `name` as it is written there (`Checks.Options`
/// for a nested one in a completion).
fn class_header(node: &Syn, name: &str) -> Option<String> {
    class_header_in(node, name, &|text| collapsed(text))
}

/// [`class_header`] with each written type passed through `written`.
fn class_header_in(node: &Syn, name: &str, written: &dyn Fn(&str) -> String) -> Option<String> {
    let mut words = modifier_words(node);
    words.push(
        match node.kind.as_str() {
            "interface_declaration" => "interface",
            "enum_declaration" => "enum",
            "record_declaration" => "record",
            "annotation_type_declaration" => "@interface",
            _ => "class",
        }
        .to_owned(),
    );
    let mut head = format!("{} {name}", words.join(" "));
    if let Some(parameters) = node.first("type_parameters") {
        head.push_str(&written(&parameters.text));
    }
    for part in ["superclass", "interfaces", "extends_interfaces"] {
        if let Some(part) = node.first(part).or_else(|| node.child(part)) {
            head.push('\n');
            head.push_str(&written(&part.text));
        }
    }
    Some(head)
}

/// `text`, the types a declaration of a library writes, as a decompiled class
/// writes them: each by its full name, except a top-level type of `java.lang`
/// and `class` itself (the type `declaration` is a member of), which keep
/// their simple names.
fn qualified_types(snapshot: &Snapshot, declaration: &Found, class: &Found, text: &str) -> String {
    let text = collapsed(text);
    let mut parameters = crate::feature::semantic::type_parameter_names(declaration.node);
    let mut outer = outer_of(declaration);
    while let Some(owner) = outer {
        parameters.extend(crate::feature::semantic::type_parameter_names(owner.node));
        outer = outer_of(&owner);
    }
    let itself = qualified_name(snapshot, class);
    let mut written = String::with_capacity(text.len() + 32);
    let mut rest = text.as_str();
    while let Some(start) =
        rest.find(|character: char| character.is_alphabetic() || character == '_')
    {
        written.push_str(&rest[..start]);
        let tail = &rest[start..];
        let end = tail
            .find(|character: char| {
                !(character.is_alphanumeric() || matches!(character, '_' | '$' | '.'))
            })
            .unwrap_or(tail.len());
        // A trailing dot belongs to what follows (`...`).
        let token = tail[..end].trim_end_matches('.');
        let (first, more) = match token.split_once('.') {
            Some((first, more)) => (first, Some(more)),
            None => (token, None),
        };
        let named = (first.starts_with(char::is_uppercase)
            && !parameters.iter().any(|name| name == first))
        .then(|| snapshot.type_named(first, declaration.file))
        .flatten()
        .filter(|class| is_type_declaration(&class.node.kind));
        match named {
            Some(named) => {
                let name = qualified_name(snapshot, &named).unwrap_or_default();
                let top_level = outer_of(&named).is_none();
                let own = snapshot.package(named.file).unwrap_or_default();
                match more {
                    None if top_level && own == "java.lang" || itself.as_deref() == Some(&name) => {
                        written.push_str(first)
                    }
                    None => written.push_str(&name),
                    Some(more) => written.push_str(&format!("{name}.{more}")),
                }
            }
            None => written.push_str(token),
        }
        written.push_str(&tail[token.len()..end]);
        rest = &tail[end..];
    }
    written.push_str(rest);
    written
}

/// A Java type as Kotlin writes the platform type of it.
fn kotlin_type(text: &str) -> String {
    let text = text.trim();
    if let Some(element) = text.strip_suffix("[]") {
        return match element {
            "int" | "long" | "short" | "byte" | "char" | "float" | "double" | "boolean" => {
                format!("{}Array!", kotlin_primitive(element))
            }
            _ => format!("Array<{}>!", kotlin_type(element)),
        };
    }
    if text == "void" {
        return "Unit".to_owned();
    }
    if matches!(
        text,
        "int" | "long" | "short" | "byte" | "char" | "float" | "double" | "boolean"
    ) {
        return kotlin_primitive(text).to_owned();
    }
    let text = if text == "Object" { "Any" } else { text };
    // `? super T` is `in T`, `? extends T` is `out T`.
    if let Some(bound) = text.strip_prefix("? super ") {
        return format!("in {}", kotlin_type(bound).trim_end_matches('!'));
    }
    if let Some(bound) = text.strip_prefix("? extends ") {
        return format!("out {}", kotlin_type(bound).trim_end_matches('!'));
    }
    match text.split_once('<') {
        Some((name, rest)) => {
            let inside = rest.trim_end().trim_end_matches('>');
            let mut arguments = Vec::new();
            let mut depth = 0;
            let mut from = 0;
            for (at, character) in inside.char_indices() {
                match character {
                    '<' => depth += 1,
                    '>' => depth -= 1,
                    ',' if depth == 0 => {
                        arguments.push(kotlin_type(&inside[from..at]));
                        from = at + 1;
                    }
                    _ => {}
                }
            }
            arguments.push(kotlin_type(&inside[from..]));
            let name = kotlin_class_name(name);
            // Kotlin reads the Java `Iterator` as its mutable one; one over
            // a Java collection type (`Map.Entry`) is either, as is that.
            if name == "Iterator" {
                let mapped = arguments.iter().any(|argument| argument.starts_with("Map.Entry<"));
                if mapped {
                    let arguments: Vec<String> = arguments
                        .iter()
                        .map(|argument| match argument.strip_prefix("Map.Entry<") {
                            Some(rest) => format!("(Mutable)Map.(Mutable)Entry<{rest}"),
                            None => argument.clone(),
                        })
                        .collect();
                    return format!("(Mutable)Iterator<{}>!", arguments.join(", "));
                }
                return format!("MutableIterator<{}>!", arguments.join(", "));
            }
            format!("{name}<{}>!", arguments.join(", "))
        }
        None if text == "?" => "*".to_owned(),
        None => format!("{}!", kotlin_class_name(text)),
    }
}

/// A class as Kotlin names it: without its package (`Map.Entry` for
/// `java.util.Map.Entry`), a nested one by the types it is nested in.
fn kotlin_class_name(written: &str) -> &str {
    let mut rest = written;
    while let Some((first, more)) = rest.split_once('.') {
        if !first.starts_with(char::is_lowercase) {
            break;
        }
        rest = more;
    }
    rest
}

fn kotlin_primitive(name: &str) -> &'static str {
    match name {
        "int" => "Int",
        "long" => "Long",
        "short" => "Short",
        "byte" => "Byte",
        "char" => "Char",
        "float" => "Float",
        "double" => "Double",
        _ => "Boolean",
    }
}

fn method_kotlin(node: &Syn, owner: &Found) -> Option<String> {
    let modifiers = modifier_words(node);
    let has = |word: &str| modifiers.iter().any(|modifier| modifier == word);
    let owner_final = modifier_words(owner.node)
        .iter()
        .any(|word| word == "final")
        || matches!(
            owner.node.kind.as_str(),
            "enum_declaration" | "record_declaration"
        );
    let prefix = if has("abstract") {
        "abstract "
    } else if has("static") || has("final") || has("private") || owner_final {
        ""
    } else {
        "open "
    };
    let parameters: Vec<String> = node
        .child("parameters")?
        .children
        .iter()
        .filter(|parameter| parameter.kind == "formal_parameter")
        .filter_map(|parameter| {
            Some(format!(
                "{}: {}",
                parameter.child("name")?.text,
                kotlin_type(&parameter.child("type")?.text)
            ))
        })
        .collect();
    let returns = kotlin_type(&node.child("type")?.text);
    let returns = if returns == "Unit" {
        String::new()
    } else {
        format!(": {returns}")
    };
    let type_parameters = match node.first("type_parameters") {
        Some(declared) => format!("<{}> ", kotlin_type_parameters(declared)?),
        None => String::new(),
    };
    Some(format!(
        "{prefix}fun {type_parameters}{}({}){returns}",
        node.child("name")?.text,
        parameters.join(", ")
    ))
}

/// The type parameters of a Java method as Kotlin writes them: `T : Any!`
/// for one with no bound, `T : JsonNode!` for one with a bound. `None` for
/// a parameter with several bounds, which Kotlin writes in a `where`.
fn kotlin_type_parameters(declared: &Syn) -> Option<String> {
    let inside = declared
        .text
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>');
    let mut names = Vec::new();
    let mut depth = 0;
    let mut from = 0;
    for (at, character) in inside.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                names.push(&inside[from..at]);
                from = at + 1;
            }
            _ => {}
        }
    }
    names.push(&inside[from..]);
    names
        .into_iter()
        .map(|parameter| {
            let (name, bound) = match parameter.split_once(" extends ") {
                Some((name, bound)) => (name.trim(), Some(bound.trim())),
                None => (parameter.trim(), None),
            };
            match bound {
                Some(bound) if bound.contains('&') => None,
                Some(bound) => Some(format!("{name} : {}", kotlin_type(bound))),
                None => Some(format!("{name} : Any!")),
            }
        })
        .collect::<Option<Vec<_>>>()
        .map(|parameters| parameters.join(", "))
}

fn class_kotlin(node: &Syn) -> Option<String> {
    let modifiers = modifier_words(node);
    let has = |word: &str| modifiers.iter().any(|modifier| modifier == word);
    let mut words = String::new();
    let (keyword, closed) = match node.kind.as_str() {
        "interface_declaration" => ("interface", true),
        "enum_declaration" => ("enum class", true),
        "annotation_type_declaration" => ("annotation class", true),
        "record_declaration" => ("class", true),
        _ => ("class", has("final")),
    };
    if has("abstract") && keyword == "class" {
        words.push_str("abstract ");
    } else if !closed && keyword == "class" {
        words.push_str("open ");
    }
    let mut head = format!("{words}{keyword} {}", node.child("name")?.text);
    if let Some(parameters) = node.first("type_parameters") {
        head.push_str(&collapsed(&parameters.text));
    }
    let mut supertypes = Vec::new();
    if let Some(superclass) = node
        .first("superclass")
        .or_else(|| node.child("superclass"))
    {
        let name = collapsed(superclass.text.trim_start_matches("extends"));
        supertypes.push(format!("{}()", kotlin_type(&name).trim_end_matches('!')));
    }
    for part in ["interfaces", "extends_interfaces"] {
        if let Some(interfaces) = node.first(part).or_else(|| node.child(part)) {
            let list = interfaces
                .text
                .trim_start_matches("implements")
                .trim_start_matches("extends");
            for interface in list.split(',') {
                let interface = kotlin_type(interface);
                // Kotlin sees the Java `Iterable` as its mutable one.
                let interface = match interface.strip_prefix("Iterable<") {
                    Some(arguments) => format!("MutableIterable<{arguments}"),
                    None => interface,
                };
                supertypes.push(interface.trim_end_matches('!').to_owned());
            }
        }
    }
    if !supertypes.is_empty() {
        head.push_str(&format!(" : {}", supertypes.join(", ")));
    }
    Some(head)
}

/// The Javadoc `comment` as the Kotlin LSP writes it as Markdown.
fn javadoc(comment: &str, link: &dyn Fn(&str) -> Option<String>) -> String {
    let body = comment.trim_start_matches("/**").trim_end_matches("*/");
    let mut lines: Vec<&str> = body.lines().collect();
    if lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    if lines.last().is_some_and(|line| line.trim().is_empty()) {
        lines.pop();
    }
    let lines: Vec<String> = lines
        .iter()
        .map(|line| {
            let line = line.trim_end();
            let trimmed = line.trim_start();
            trimmed.strip_prefix('*').unwrap_or(line).to_owned()
        })
        .collect();
    let first_tag = lines
        .iter()
        .position(|line| line.trim_start().starts_with('@'));
    let (description, tags) = lines.split_at(first_tag.unwrap_or(lines.len()));
    let mut description = description.join("\n");
    // `{@return X}` is the description "Returns X." and a `@return X` tag.
    let mut returned = None;
    if let Some(at) = description.find("{@return ") {
        let mut depth = 0;
        let mut end = None;
        for (index, character) in description[at..].char_indices() {
            match character {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(at + index);
                        break;
                    }
                }
                _ => {}
            }
        }
        if let Some(end) = end {
            let inner = description[at + "{@return ".len()..end].to_owned();
            description = format!(
                "{}Returns {}.{}",
                &description[..at],
                inner.replace('\n', " "),
                &description[end + 1..]
            );
            returned = Some(inner);
        }
    }
    let ends_blank = description.ends_with('\n') || description.is_empty();
    let mut text = inline(&description, link);
    if tags.is_empty() && returned.is_none() {
        return text;
    }
    text.push_str(if ends_blank { "\n \n\n" } else { "\n\n" });
    let mut entries: Vec<(String, String)> = Vec::new();
    entries.extend(returned.map(|inner| ("return".to_owned(), inner)));
    for line in tags {
        let trimmed = line.trim_start();
        if let Some(tag) = trimmed.strip_prefix('@') {
            let (name, rest) = tag.split_once(char::is_whitespace).unwrap_or((tag, ""));
            entries.push((name.to_owned(), rest.trim_start().to_owned()));
        } else if let Some((_, last)) = entries.last_mut() {
            last.push('\n');
            last.push_str(line);
        }
    }
    let rendered: Vec<String> = entries
        .iter()
        .map(|(name, content)| {
            let label = match name.as_str() {
                "return" => "Returns",
                "since" => "Since",
                "author" => "Author",
                "param" => "Params",
                "throws" | "exception" => "Throws",
                "see" => "See also",
                "deprecated" => "Deprecated",
                "version" => "Version",
                other => other,
            };
            format!("**{label}:**\n{}", inline(content.trim_end(), link))
        })
        .collect();
    text.push_str(&rendered.join("  \n\n"));
    text
}

/// `{@link …}`, `{@code …}` and `<p>` of a Javadoc text as Markdown.
fn inline(text: &str, link: &dyn Fn(&str) -> Option<String>) -> String {
    let text = text.replace("<p>", "");
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    while let Some(at) = rest.find("{@") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[at..]);
            rest = "";
            break;
        };
        let inside = &after[..end];
        let (tag, content) = inside
            .split_once(char::is_whitespace)
            .map_or((inside, ""), |(tag, _)| (tag, &inside[tag.len()..]));
        match tag {
            "code" | "literal" => {
                let content = content.strip_prefix(' ').unwrap_or(content);
                if tag == "code" {
                    out.push_str(&format!("`{content}`"));
                } else {
                    out.push_str(content);
                }
            }
            "link" | "linkplain" => {
                let spacing: String = content.chars().take_while(|c| c.is_whitespace()).collect();
                // One space after the tag is the tag's own.
                let spacing = spacing.strip_prefix(' ').unwrap_or(&spacing).to_owned();
                let content = content.trim();
                let mut depth = 0;
                let split = content.char_indices().find(|(_, character)| {
                    match character {
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    depth == 0 && character.is_whitespace()
                });
                let (reference, label) = match split {
                    Some((at, _)) => (&content[..at], Some(content[at..].trim())),
                    None => (content, None),
                };
                let display = label.map_or_else(
                    || format!("`{}`", reference.trim_start_matches('#').replace('#', ".")),
                    str::to_owned,
                );
                out.push_str(&spacing);
                match link(reference) {
                    Some(target) => out.push_str(&format!("[{display}]({target})")),
                    None if label.is_some() => out.push_str(&display),
                    None => out.push_str(&display),
                }
                // A line that ends with a link goes on after a space.
                if let Some(following) = after[end + 1..].strip_prefix('\n') {
                    out.push(' ');
                    rest = following;
                    continue;
                }
            }
            _ => out.push_str(&rest[at..at + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_java_iterator_is_the_mutable_one() {
        assert_eq!(kotlin_type("Iterator<JsonNode>"), "MutableIterator<JsonNode!>!");
        assert_eq!(
            kotlin_type("Iterator<Map.Entry<String, JsonNode>>"),
            "(Mutable)Iterator<(Mutable)Map.(Mutable)Entry<String!, JsonNode!>!>!"
        );
    }

    #[test]
    fn a_wildcard_bound_is_a_variance() {
        assert_eq!(kotlin_type("Consumer<? super JsonNode>"), "Consumer<in JsonNode>!");
        assert_eq!(kotlin_type("List<? extends Number>"), "List<out Number>!");
    }

    #[test]
    fn a_class_is_named_without_its_package() {
        assert_eq!(kotlin_class_name("java.util.Map.Entry"), "Map.Entry");
        assert_eq!(
            kotlin_class_name("JsonSerializable.Base"),
            "JsonSerializable.Base"
        );
        assert_eq!(kotlin_class_name("String"), "String");
    }

    #[test]
    fn a_java_type_parameter_is_written_with_its_platform_bound() {
        let parameters = |text: &str| {
            let tree = crate::parser::syntax(crate::language::Language::Java)
                .tree(&format!("class A {{ {text} void f() {{}} }}"));
            let class = tree.first("class_declaration")?;
            let method = class.child("body")?.first("method_declaration")?;
            kotlin_type_parameters(method.first("type_parameters")?)
        };
        assert_eq!(parameters("<T>").as_deref(), Some("T : Any!"));
        assert_eq!(
            parameters("<T extends JsonNode>").as_deref(),
            Some("T : JsonNode!")
        );
        assert_eq!(parameters("<T extends A & B>"), None);
    }
}
