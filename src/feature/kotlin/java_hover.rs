//! What hover shows of a Java declaration a Kotlin file uses, as the Kotlin
//! LSP writes it: where the declaration is from (with a link to it), the
//! Java header, the Javadoc, then the declaration as Kotlin sees it.

use crate::feature::semantic::{Found, Snapshot};
use crate::parser::Syn;

/// The hover of `found`, a Java declaration of the JDK, for a Kotlin file.
/// `None` where the declaration is none of those this writes.
pub(super) fn markup(snapshot: &Snapshot, found: &Found) -> Option<String> {
    let home = snapshot
        .libraries()?
        .jdk_home()?
        .to_string_lossy()
        .into_owned();
    let (java, kotlin, origin) = match found.node.kind.as_str() {
        "method_declaration" => {
            let owner = snapshot.owner_of(found)?;
            (
                method_header(found.node)?,
                method_kotlin(found.node, &owner)?,
                from_class(snapshot, &home, &owner)?,
            )
        }
        "class_declaration"
        | "interface_declaration"
        | "enum_declaration"
        | "record_declaration"
        | "annotation_type_declaration" => (
            class_header(found.node, &found.name.text)?,
            class_kotlin(found.node)?,
            match outer_of(snapshot, found) {
                Some(owner) => from_class(snapshot, &home, &owner)?,
                None => format!("From package: `{}`", snapshot.package(found.file)?),
            },
        ),
        _ => return None,
    };
    let mut text = format!("{origin}\n```java\n{java}\n```\n");
    if let Some(comment) = snapshot.javadoc_comment(found) {
        let scope = if found.node.kind.ends_with("_declaration")
            && found.node.kind != "method_declaration"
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

fn from_class(snapshot: &Snapshot, home: &str, owner: &Found) -> Option<String> {
    let mut name = qualified_name(snapshot, owner)?;
    // A generic class with its type parameters: `java.util.Collection<E>`.
    let parameters = crate::feature::semantic::type_parameter_names(owner.node);
    if !parameters.is_empty() {
        name.push_str(&format!("<{}>", parameters.join(", ")));
    }
    let link = place(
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
            let mut names = outer_names(snapshot, found);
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
pub(super) fn kotlin_view(node: &Syn) -> Option<(&Syn, String, String, Vec<String>)> {
    let name = node.child("name")?;
    let mut parameters = Vec::new();
    for parameter in &node.child("parameters")?.children {
        match parameter.kind.as_str() {
            "formal_parameter" => parameters.push(format!(
                "{}: {}",
                parameter.child("name")?.text,
                kotlin_type(&parameter.child("type")?.text)
            )),
            // `String... rest` is `vararg rest: String!`.
            "spread_parameter" => {
                let (written, named) = parameter.text.rsplit_once("...")?;
                let written = written
                    .split_whitespace()
                    .filter(|word| !word.starts_with('@') && *word != "final")
                    .collect::<Vec<_>>()
                    .join(" ");
                parameters.push(format!("vararg {}: {}", named.trim(), kotlin_type(&written)));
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
fn outer_of<'a>(snapshot: &'a Snapshot, class: &Found<'a>) -> Option<Found<'a>> {
    snapshot
        .owner_of(class)
        .filter(|owner| !std::ptr::eq(owner.node, class.node))
}

/// The names of the types `class` is nested in, outermost first.
fn outer_names(snapshot: &Snapshot, class: &Found) -> Vec<String> {
    let mut names = Vec::new();
    let mut current = class.clone();
    while let Some(outer) = outer_of(snapshot, &current) {
        names.push(outer.name.text.clone());
        current = outer;
    }
    names.reverse();
    names
}

pub(super) fn qualified_name(snapshot: &Snapshot, class: &Found) -> Option<String> {
    let mut names = outer_names(snapshot, class);
    names.push(class.name.text.clone());
    let package = snapshot.package(class.file)?;
    Some(format!("{package}.{}", names.join(".")))
}

/// The `command:` link that opens `line`:`column` of a JDK source file, as
/// the Kotlin LSP writes it: the whole JSON of the command, URL-encoded.
fn place(
    home: &str,
    file: &crate::feature::semantic::FileView,
    line: u32,
    column: u32,
) -> Option<String> {
    let module = crate::feature::inlay::jdk_module(&file.uri)?;
    let segments: Vec<&str> = file.uri.path_segments()?.collect();
    let at = segments.iter().position(|segment| *segment == module)?;
    let inside = segments[at..].join("/");
    let target = format!("jar://{home}/lib/src.zip!/{inside}");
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
    let mut words = modifier_words(node);
    if let Some(parameters) = node.first("type_parameters") {
        words.push(collapsed(&parameters.text));
    }
    words.push(collapsed(&node.child("type")?.text));
    let name = node.child("name")?;
    let parameters = collapsed(&node.child("parameters")?.text);
    let throws = node
        .first("throws")
        .map(|throws| format!(" {}", collapsed(&throws.text)))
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
        head.push_str(&collapsed(&parameters.text));
    }
    for part in ["superclass", "interfaces", "extends_interfaces"] {
        if let Some(part) = node.first(part).or_else(|| node.child(part)) {
            head.push('\n');
            head.push_str(&collapsed(&part.text));
        }
    }
    Some(head)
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
            format!(
                "{}<{}>!",
                name.rsplit('.').next().unwrap_or(name),
                arguments.join(", ")
            )
        }
        None if text == "?" => "*".to_owned(),
        None => format!("{}!", text.rsplit('.').next().unwrap_or(text)),
    }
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
    Some(format!(
        "{prefix}fun {}({}){returns}",
        node.child("name")?.text,
        parameters.join(", ")
    ))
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
                supertypes.push(kotlin_type(interface).trim_end_matches('!').to_owned());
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
