//! What hover shows of a Java declaration a Kotlin file uses, as the Kotlin
//! LSP writes it: where the declaration is from (with a link to it), the
//! Java header, the Javadoc, then the declaration as Kotlin sees it.

use crate::feature::semantic::{Found, Snapshot};
use crate::parser::Syn;

use super::javadoc_html::{
    anchor_at, find_tag, headings, has_plain_label, lists, named_anchor_len, plain,
    split_blockquote, tag_rank,
};

/// The hover of `found`, a Java declaration of the JDK, for a Kotlin file.
/// `None` where the declaration is none of those this writes.
pub(super) fn markup(snapshot: &Snapshot, found: &Found) -> Option<String> {
    markup_of(snapshot, found, true)
}

/// A Java method or constructor as the Kotlin LSP's signature help writes it:
/// Kotlin parameters and return type, and under them the class it is from and
/// its Java header. `None` for a declaration of another language.
pub(super) fn signature(snapshot: &Snapshot, found: &Found) -> Option<crate::feature::ForeignSignature> {
    if found.file.language != crate::language::Language::Java {
        return None;
    }
    let returns = match found.node.kind.as_str() {
        "method_declaration" => Some(kotlin_type(&found.node.child("type")?.text)),
        "constructor_declaration" => None,
        _ => return None,
    };
    Some(crate::feature::ForeignSignature {
        parameters: kotlin_parameters(found.node, false)?,
        returns,
        documentation: markup_of(snapshot, found, false).map(|text| text.trim_end().to_owned()),
    })
}

/// [`markup`], with the declaration as Kotlin sees it at its end only where
/// `with_kotlin` (hover has it, a completion item does not).
fn markup_of(snapshot: &Snapshot, found: &Found, with_kotlin: bool) -> Option<String> {
    let jar = is_class_stub(snapshot, found.file);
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
                        true,
                    )?,
                    method_kotlin(found.node, &owner, false)?,
                )
            } else {
                super::java_method::annotated(snapshot, found, &owner)?
            };
            (header, kotlin, owner_origin(snapshot, &owner)?)
        }
        "enum_constant" => {
            let owner = snapshot.owner_of(found)?;
            let (header, kotlin) = super::java_purity::enum_constant(&owner, found)?;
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
            {
                class_header(found.node, &outer_names(found).into_iter().chain([found.name.text.clone()]).collect::<Vec<_>>().join("."))?
            },
            class_kotlin(found.node)?,
            match outer_of(found) {
                Some(owner) => from_class(snapshot, &home, &owner).or_else(|| package_origin(snapshot, found))?,
                None => format!("From package: `{}`", snapshot.package(found.file)?),
            },
        ),
        "constructor_declaration" => super::java_constructor_hover::parts(snapshot, found)?,
        _ => return None,
    };
    let mut text = format!("{origin}\n```java\n{java}\n```\n");
    if jar && found.node.kind == "method_declaration" {
        text.push_str(&super::java_method::specified_section(snapshot, &home, found));
        text.push_str(&super::java_method::thrown_section(snapshot, &home, found));
    }
    // A library without its sources attached has no Javadoc for the Kotlin LSP
    // to show.
    let documented = !jar || is_type_declaration(&found.node.kind);
    // A method with no Javadoc of its own shows the one it inherits.
    let inherits = documented && found.node.kind == "method_declaration" && snapshot.javadoc_comment(found).is_none();
    let (at, lead) = match inherits.then(|| super::java_method::inherited_documentation(snapshot, &home, found)).flatten() {
        Some((up, lead)) => (up, lead),
        None => (found.clone(), "---".to_owned()),
    };
    if documented && let Some(comment) = snapshot.javadoc_comment(&at) {
        let scope = if at.node.kind.ends_with("_declaration")
            && !matches!(
                at.node.kind.as_str(),
                "method_declaration" | "field_declaration" | "constructor_declaration"
            )
        {
            Some(at.clone())
        } else {
            snapshot.owner_of(&at)
        };
        let inherited = super::java_method::inherited_blocks(snapshot, &home, found);
        let with_return = super::java_method::with_inherited_return(snapshot, found, comment);
        let comment = with_return.as_deref().unwrap_or(comment);
        let doc = javadoc(
            comment,
            &Links {
                target: &|reference| link_of(snapshot, &home, &at, scope.as_ref(), reference),
                imported: &|name| {
                    let import = format!("import {name};");
                    at.file.text.lines().any(|line| line.trim() == import)
                },
                relative: &|page| {
                    let class = page_type(snapshot, &at, page)?;
                    link_of(snapshot, &home, &at, scope.as_ref(), &class)
                },
                owner: scope.as_ref().map(|owner| owner.name.text.as_str()),
                inherited: &inherited,
            },
        );
        text.push_str(&format!("\n{lead}\n\n{doc}\n"));
    }
    if with_kotlin {
        text.push_str(&format!("````kotlin\n{kotlin}\n````\n"));
    }
    Some(text)
}

fn package_origin(snapshot: &Snapshot, class: &Found) -> Option<String> {
    Some(format!("From package: `{}`", snapshot.package(class.file)?))
}

/// A class's qualified name with its type parameters and their bounds, as
/// the Kotlin LSP writes where a member is from:
/// `java.util.Collection<E>`, `Stub<T extends pkg.StubElement<?>>`.
fn name_with_parameters(snapshot: &Snapshot, owner: &Found) -> Option<String> {
    let mut name = qualified_name(snapshot, owner)?;
    let parameters: Vec<String> = owner
        .node
        .child("type_parameters")
        .map(|list| {
            list.all("type_parameter")
                .map(|parameter| qualified_types(snapshot, owner, owner, &parameter.text))
                .collect()
        })
        .unwrap_or_default();
    if !parameters.is_empty() {
        name.push_str(&format!("<{}>", parameters.join(", ")));
    }
    Some(name)
}

fn from_class(snapshot: &Snapshot, home: &str, owner: &Found) -> Option<String> {
    let name = name_with_parameters(snapshot, owner)?;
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
    // A method of the JDK has its annotated header and its Javadoc, as hover.
    if found.node.kind == "method_declaration"
        && found.file.library
        && !is_jar_source(found.file)
        && let Some(text) = markup_of(snapshot, found, false)
    {
        return Some(text);
    }
    let (origin, header) = match found.node.kind.as_str() {
        "method_declaration" => (
            owner_origin(snapshot, &snapshot.owner_of(found)?)?,
            super::nested_names::method_header(snapshot, found)?,
        ),
        "field_declaration" => (
            owner_origin(snapshot, &snapshot.owner_of(found)?)?,
            field_header(found.node, found.name)?,
        ),
        "enum_constant" => {
            let owner = snapshot.owner_of(found)?;
            (owner_origin(snapshot, &owner)?, super::java_purity::enum_constant(&owner, found)?.0)
        }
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
    let words = modifier_words(node);
    let keyword = if words.iter().any(|word| word == "final") {
        "val"
    } else {
        "var"
    };
    // The Kotlin LSP marks a static field `static`.
    let marker = if words.iter().any(|word| word == "static") {
        "static "
    } else {
        ""
    };
    Some(format!(
        "{marker}{keyword} {}: {}",
        name.text,
        kotlin_type(&node.child("type")?.text)
    ))
}

/// `From class: [`com.demo.Checks`](…)`: the class a member is from, linked
/// to where it is written.
pub(super) fn owner_origin(snapshot: &Snapshot, owner: &Found) -> Option<String> {
    let home = snapshot
        .libraries()
        .and_then(|libraries| libraries.jdk_home())
        .map(|home| home.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A class of the workspace is linked where it is written.
    from_class(snapshot, &home, owner).or_else(|| {
        let name = name_with_parameters(snapshot, owner)?;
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

/// The parameters of a Java method or constructor as Kotlin writes them
/// (`text: String!`, `vararg rest: String!`); see [`kotlin_view`] for `class_file`.
pub(super) fn kotlin_parameters(node: &Syn, class_file: bool) -> Option<Vec<String>> {
    let mut parameters = Vec::new();
    let nameless = class_file && node.child("body").is_none();
    let named = |index: usize, written: &str| {
        if nameless {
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
    Some(parameters)
}

/// A Java method as a Kotlin completion lists it: its name, its parameters
/// (`(path: String!)`), what it returns (`Boolean`) in Kotlin's platform
/// types, and the modifiers it is written with.
///
/// A method of a class file (`class_file`: a library read from its jar) has
/// parameter names only when it has a body (the local variable table is
/// where they come from): the Kotlin LSP calls those of an abstract method
/// `p0`, `p1`, …
pub(super) fn kotlin_view(
    node: &Syn,
    class_file: bool,
) -> Option<(&Syn, String, String, Vec<String>)> {
    let name = node.child("name")?;
    let parameters = kotlin_parameters(node, class_file)?;
    Some((
        name,
        format!("({})", parameters.join(", ")),
        kotlin_type(&node.child("type")?.text),
        modifier_words(node),
    ))
}

/// The type a type is declared in, none for a top-level one.
pub(super) fn outer_of<'a>(class: &Found<'a>) -> Option<Found<'a>> {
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
pub(super) fn outer_names(class: &Found) -> Vec<String> {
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

/// Whether `file` is the stub of a compiled class of a library, not a source
/// file of the JDK or of a library's sources jar: only a stub has no Javadoc
/// and writes its types qualified.
pub(super) fn is_class_stub(snapshot: &Snapshot, file: &crate::feature::semantic::FileView) -> bool {
    is_jar_source(file)
        && snapshot
            .libraries()
            .and_then(|libraries| libraries.file_at(&file.uri))
            .is_none_or(|entry| crate::dependency_sync::decompile::is_stubs_jar(&entry.jar))
}

/// Whether `file` is a source of a library jar, not of the JDK.
pub(super) fn is_jar_source(file: &crate::feature::semantic::FileView) -> bool {
    file.library && crate::feature::inlay::jdk_module(&file.uri).is_none()
}

/// The `command:` link that opens `line`:`column` of a JDK source file, or
/// of a file of a library's jar, as the Kotlin LSP writes it: the whole JSON
/// of the command, URL-encoded.
pub(super) fn place(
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

pub(super) fn encode(text: &str) -> String {
    text.bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'-' | b'_' => {
                char::from(byte).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

/// The type a relative page (`../../lang/Character.html#unicode`) of the
/// Javadoc of `found` is about.
fn page_type(snapshot: &Snapshot, found: &Found, page: &str) -> Option<String> {
    let stem = page.split('#').next()?.strip_suffix(".html")?;
    let package = snapshot.package(found.file)?;
    let mut path: Vec<&str> = package.split('.').collect();
    for segment in stem.split('/') {
        match segment {
            ".." => {
                path.pop()?;
            }
            "." => {}
            other => path.push(other),
        }
    }
    let class = path.pop()?;
    class.starts_with(char::is_uppercase).then(|| class.to_owned())
}

/// The link a `{@link reference}` of the Javadoc of `found` makes.
fn link_of(
    snapshot: &Snapshot,
    home: &str,
    found: &Found,
    scope: Option<&Found>,
    reference: &str,
) -> Option<String> {
    // `{@docRoot}` is the folder of the file's package in the sources jar,
    // as the Kotlin LSP reads it.
    if reference.starts_with("{@docRoot}") {
        let module = crate::feature::inlay::jdk_module(&found.file.uri)?;
        let segments: Vec<&str> = found.file.uri.path_segments()?.collect();
        let at = segments.iter().position(|segment| *segment == module)?;
        let folder = segments[at..segments.len() - 1].join("/");
        return Some(format!("jar:file:///{home}/lib/src.zip!/{folder}/{reference}"));
    }
    let (class, member) = match reference.split_once('#') {
        Some((class, member)) => (class, Some(member)),
        None => (reference, None),
    };
    // `Type##anchor` names a place inside the type's documentation.
    let member = member.filter(|member| !member.starts_with('#'));
    // `name(Type, Type)`: the overload with that many parameters.
    let arity = member.and_then(|member| {
        let list = member.split_once('(')?.1.trim_end().strip_suffix(')')?;
        Some(if list.trim().is_empty() { 0 } else { top_level_commas(list) + 1 })
    });
    let member = member.map(|member| member.split('(').next().unwrap_or(member).trim());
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
            let by_arity = members
                .iter()
                .position(|candidate| arity.is_none_or(|wanted| parameter_count(candidate.node) == Some(wanted)));
            members.into_iter().nth(by_arity.unwrap_or(0))?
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

/// `text` cut at the commas that are not inside `<>` or `()`.
fn split_top_level(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (at, character) in text.char_indices() {
        match character {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                parts.push(&text[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&text[start..]);
    parts
}

/// The commas of `text` that are not inside `<>` or `()`.
fn top_level_commas(text: &str) -> usize {
    let mut depth = 0i32;
    let mut commas = 0;
    for character in text.chars() {
        match character {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => commas += 1,
            _ => {}
        }
    }
    commas
}

/// How many parameters a method or constructor declares.
fn parameter_count(node: &Syn) -> Option<usize> {
    let parameters = node.first("formal_parameters").or_else(|| node.child("parameters"))?;
    Some(
        parameters
            .children
            .iter()
            .filter(|child| matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter"))
            .count(),
    )
}

pub(super) fn collapsed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub(super) fn modifier_words(node: &Syn) -> Vec<String> {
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


/// The header of a method with each written type passed through `written`:
/// a class file has no imports, so its types are written in full, and its
/// parameters one to a line (`stacked`).
pub(super) fn method_header_in(
    node: &Syn,
    written: &dyn Fn(&str) -> String,
    stacked: bool,
    own_line: bool,
) -> Option<String> {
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
    // A decompiled signature has `throws` on a line of its own, and so has
    // the header of a hover.
    let throws = node
        .first("throws")
        .map(|throws| {
            format!(
                "{}{}",
                if stacked || own_line { "\n" } else { " " },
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

/// `text` with a space after each comma that has none.
fn spaced_commas(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 4);
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        out.push(character);
        if character == ',' && characters.peek().is_some_and(|next| !next.is_whitespace()) {
            out.push(' ');
        }
    }
    out
}

/// The header of a type, `name` as it is written there (`Checks.Options`
/// for a nested one in a completion).
fn class_header(node: &Syn, name: &str) -> Option<String> {
    class_header_in(node, name, &|text| collapsed(text))
}

/// [`class_header`] with each written type passed through `written`.
fn class_header_in(node: &Syn, name: &str, written: &dyn Fn(&str) -> String) -> Option<String> {
    // The Kotlin LSP writes a class file's header: `<K, V>`, not the source's `<K,V>`.
    let written = |text: &str| spaced_commas(&written(text));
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
    if node.kind == "annotation_type_declaration" {
        head.push_str("\nextends java.lang.annotation.Annotation");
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
pub(super) fn kotlin_type(text: &str) -> String {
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
    // `? super T` is `in T`, `? extends T` is `out T`; a class bound has no
    // `!` unless it has type arguments (`out Comparable<in T!>!`). A type
    // variable's is added by `completion::platform_variances`.
    for (wildcard, variance) in [("? super ", "in"), ("? extends ", "out")] {
        if let Some(bound) = text.strip_prefix(wildcard) {
            let bound = kotlin_type(bound);
            let bound = if bound.contains('<') { bound.as_str() } else { bound.trim_end_matches('!') };
            return format!("{variance} {bound}");
        }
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

/// `class_file`: the method is read from a compiled class, so an abstract one
/// has `p0`, `p1`, … for names (see [`kotlin_view`]). The JDK is read that way.
pub(super) fn method_kotlin(node: &Syn, owner: &Found, class_file: bool) -> Option<String> {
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
    } else if has("final")
        || has("private")
        || owner_final
        // An interface method with no body is abstract; Kotlin writes no
        // modifier for it. A static one of an interface cannot be overridden.
        || (owner.node.kind == "interface_declaration"
            && (node.child("body").is_none() || has("static")))
    {
        ""
    } else {
        "open "
    };
    let (_, parameters, _, _) = kotlin_view(node, class_file)?;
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
        "{prefix}fun {type_parameters}{}{parameters}{returns}",
        node.child("name")?.text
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

pub(super) fn class_kotlin(node: &Syn) -> Option<String> {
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
        // A type parameter with no bound has the platform bound `Any!`.
        match kotlin_type_parameters(parameters) {
            Some(written) => head.push_str(&format!("<{written}>")),
            None => head.push_str(&collapsed(&parameters.text)),
        }
    }
    let mut supertypes = Vec::new();
    if let Some(superclass) = node
        .first("superclass")
        .or_else(|| node.child("superclass"))
    {
        let name = collapsed(superclass.text.trim_start_matches("extends"));
        supertypes.push(format!("{}()", kotlin_type(&name).trim_end_matches('!')));
    }
    // The interfaces as written, each by its raw text.
    let mut written: Vec<&str> = Vec::new();
    for part in ["interfaces", "extends_interfaces"] {
        if let Some(interfaces) = node.first(part).or_else(|| node.child(part)) {
            let list = interfaces
                .text
                .trim_start_matches("implements")
                .trim_start_matches("extends");
            written.extend(split_top_level(list));
        }
    }
    // The collections Kotlin maps (`List` is `MutableList`) come after the
    // other interfaces, and without platform marks when there are others.
    let mut mapped = Vec::new();
    let alone = written.len() == 1;
    for interface in written {
        let raw = interface.trim();
        let (name, arguments) = raw.split_once('<').unwrap_or((raw, ""));
        let name = name.trim().trim_start_matches("java.util.");
        if matches!(name, "List" | "Map" | "Collection") && !arguments.is_empty() {
            let arguments = spaced_commas(&collapsed(arguments.trim_end_matches('>')));
            mapped.push(if alone {
                let marked = kotlin_type(&format!("{name}<{arguments}>"));
                format!("Mutable{}", marked.trim_end_matches('!'))
            } else {
                format!("Mutable{name}<{arguments}>")
            });
            continue;
        }
        let interface = kotlin_type(interface);
        // Kotlin sees the Java `Iterable` as its mutable one.
        let interface = match interface.strip_prefix("Iterable<") {
            Some(arguments) => format!("MutableIterable<{arguments}"),
            None => interface,
        };
        supertypes.push(interface.trim_end_matches('!').to_owned());
    }
    supertypes.extend(mapped);
    if !supertypes.is_empty() {
        head.push_str(&format!(" : {}", supertypes.join(", ")));
    }
    Some(head)
}

/// What a Javadoc reference needs from the file it is written in.
pub(super) struct Links<'a> {
    /// The place a reference points at, as a link target.
    pub(super) target: &'a dyn Fn(&str) -> Option<String>,
    /// Whether the file imports the type of that full name.
    pub(super) imported: &'a dyn Fn(&str) -> bool,
    /// The place a relative `<a href>` (`../../lang/Character.html#x`)
    /// points at, as a link target.
    pub(super) relative: &'a dyn Fn(&str) -> Option<String>,
    /// The simple name of the type that declares the documented member.
    owner: Option<&'a str>,
    /// Blocks the Kotlin LSP writes before the tags: `**Specified by:**`.
    inherited: &'a [String],
}

/// The Javadoc `comment` as the Kotlin LSP writes it as Markdown.
fn javadoc(comment: &str, link: &Links) -> String {
    let body = comment.trim_start_matches("/**").trim_end_matches("*/");
    let mut lines: Vec<&str> = body.lines().collect();
    if lines.first().is_some_and(|line| line.trim().is_empty()) {
        lines.remove(0);
    }
    // The blank line before `*/` stays under a description that no tag follows.
    let closing = lines.last().filter(|line| line.trim().is_empty()).map(|line| line.to_string());
    if closing.is_some() {
        lines.pop();
    }
    let lines: Vec<String> = lines
        .iter()
        .map(|line| {
            let line = line.trim_end();
            let trimmed = line.trim_start();
            match trimmed.strip_prefix('*') {
                // `*<pre>` with no space after the star: the Kotlin LSP
                // writes the tag after one space, as it does `* <pre>`.
                Some(text) if text.starts_with("<pre>") || text.starts_with("</pre>") => format!(" {text}"),
                Some(text) => text.to_owned(),
                None => line.to_owned(),
            }
        })
        .collect();
    // A line inside `<pre>` that starts with `@` is code, not a block tag.
    let mut in_pre = false;
    let first_tag = lines.iter().position(|line| {
        let tag = !in_pre && line.trim_start().starts_with('@');
        in_pre = line.rfind("<pre>").map_or(in_pre, |open| line.rfind("</pre>").is_none_or(|close| close < open))
            && !line.contains("</pre>")
            || (in_pre && !line.contains("</pre>"));
        tag
    });
    let (description, tags) = lines.split_at(first_tag.unwrap_or(lines.len()));
    // A run of blank lines is one blank line.
    let mut spaced: Vec<&str> = Vec::new();
    for line in description {
        if !(line.is_empty() && spaced.last().is_some_and(|last| last.is_empty())) {
            spaced.push(line);
        }
    }
    let mut description = spaced.join("\n");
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
    if tags.is_empty() && returned.is_none() && link.inherited.is_empty() {
        return text;
    }
    match closing.filter(|_| tags.is_empty() && returned.is_none() && !link.inherited.is_empty() && !ends_blank) {
        Some(blank) => text.push_str(&format!("\n{blank}\n\n")),
        None => text.push_str(if ends_blank { "\n \n\n" } else { "\n\n" }),
    }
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
    // `@param <T>` tags make one block, a line for each type parameter.
    let (type_parameters, mut entries): (Vec<_>, Vec<_>) = entries
        .into_iter()
        .partition(|(name, content)| name == "param" && content.starts_with('<'));
    let type_block = (!type_parameters.is_empty()).then(|| {
        let lines: Vec<String> = type_parameters
            .iter()
            .map(|(_, content)| {
                let (name, description) = content.split_once(char::is_whitespace).unwrap_or((content, ""));
                format!(
                    "`{name}` &ndash;  {}",
                    inline(description.trim_start().trim_end(), link)
                )
            })
            .collect();
        format!("**Type parameters:**\n{}", lines.join("  \n"))
    });
    entries.sort_by_key(|(name, _)| tag_rank(name));
    // A block of the text and what follows it: the tags the Kotlin LSP has
    // no name for end with a line of one space.
    let mut blocks: Vec<(String, &str)> = Vec::new();
    let mut at = 0;
    while at < entries.len() {
        let name = entries[at].0.as_str();
        let same = entries[at..].iter().take_while(|(other, _)| other == name).count();
        // The references and the authors make one block each.
        let group = &entries[at..at + if matches!(name, "see" | "author" | "param") { same } else { 1 }];
        at += group.len();
        let content = group[0].1.trim_end();
        if has_plain_label(name) {
            blocks.push((format!("**{name}**\n {}", inline(content, link)), "\n \n\n"));
            continue;
        }
        let label = match name {
            "return" => "Returns",
            "since" => "Since",
            "author" => "Author",
            "param" => "Params",
            "throws" | "exception" => "Throws",
            "see" => "See Also",
            "deprecated" => "Deprecated",
            "version" => "Version",
            other => other,
        };
        let body = match name {
            "see" => group
                .iter()
                .map(|(_, content)| {
                    see_reference(content.trim(), link)
                        .unwrap_or_else(|| inline(content.trim_end(), link))
                })
                .collect::<Vec<_>>()
                .join(",  \n"),
            "param" => group
                .iter()
                .map(|(_, content)| parameter_entry(content, link))
                .collect::<Vec<_>>()
                .join("  \n"),
            "author" => {
                let names: Vec<&str> = group.iter().map(|(_, content)| content.trim_end()).collect();
                inline(&names.join(", "), link)
            }
            "throws" | "exception" => {
                thrown_entry(content, link).unwrap_or_else(|| inline(content, link))
            }
            _ => inline(content, link),
        };
        blocks.push((format!("**{label}:**\n{body}"), "  \n\n"));
    }
    blocks.extend(type_block.map(|block| (block, "  \n\n")));
    for (index, block) in link.inherited.iter().enumerate() {
        blocks.insert(index, (block.clone(), "  \n\n"));
    }
    for (index, (block, separator)) in blocks.iter().enumerate() {
        text.push_str(block);
        if index + 1 < blocks.len() {
            text.push_str(separator);
        }
    }
    text
}

/// A `@param` entry as the Kotlin LSP writes it: the name in code font, then
/// `&ndash;` and its description. A line break right after the name, one
/// before an inline tag and one after an inline tag, is a space.
fn parameter_entry(content: &str, link: &Links) -> String {
    let content = content.trim_end();
    let (name, rest) = content.split_once(char::is_whitespace).map_or((content, ""), |(name, _)| {
        (name, &content[name.len()..])
    });
    let rest = rest.strip_prefix('\n').map_or(rest.to_owned(), |after| format!(" {after}"));
    let mut joined = String::with_capacity(rest.len());
    let mut lines = rest.split('\n');
    joined.push_str(lines.next().unwrap_or(""));
    for line in lines {
        // A line break before an inline tag, and one after a line that ends
        // with one, is a space.
        let last = joined.rsplit('\n').next().unwrap_or("").trim_end();
        let after_tag = last.ends_with('}') && last.contains("{@");
        joined.push(if line.trim_start().starts_with("{@") || after_tag { ' ' } else { '\n' });
        joined.push_str(line);
    }
    format!("`{name}` &ndash;{}", inline(&joined, link))
}

/// A `@throws` entry as the Kotlin LSP writes it: the exception as a link,
/// then `&ndash;` and its description. `None` where the exception has no
/// place to link to.
fn thrown_entry(content: &str, link: &Links) -> Option<String> {
    let name = content.split_whitespace().next()?;
    let target = (link.target)(name)?;
    let simple = name.rsplit('.').next().unwrap_or(name);
    let rest = &content[name.len()..];
    let mut text = format!("[`{simple}`]({target})");
    if !rest.trim().is_empty() {
        let rest = rest.strip_prefix('\n').map_or(rest.to_owned(), |after| format!(" {after}"));
        text.push_str(&format!(" &ndash;{}", inline(&rest, link)));
    }
    Some(text)
}

/// A `@see` of one reference (`java.io.File#isAbsolute()`) as the link the
/// Kotlin LSP writes: the member (or the type) in code font. `None` where
/// the reference is text, a `<a>` or a name that is not found.
fn see_reference(content: &str, link: &Links) -> Option<String> {
    if content.is_empty() || content.starts_with(['<', '"', '{']) || content.contains(char::is_whitespace) {
        return None;
    }
    let target = (link.target)(content)?;
    let label = match content.split_once('#') {
        Some(("", member)) => member.to_owned(),
        // A member of another type than the documented member's has the type before it.
        Some((class, member)) => match class.rsplit('.').next().unwrap_or(class) {
            class if link.owner == Some(class) => member.to_owned(),
            class => format!("{class}.{member}"),
        },
        None => content.rsplit('.').next().unwrap_or(content).to_owned(),
    };
    Some(format!("[`{label}`]({target})"))
}

/// `{@link …}`, `{@code …}`, `<p>`, `<em>`, `<ul>` and `<a>` of a Javadoc
/// text as Markdown.
pub(super) fn inline(text: &str, link: &Links) -> String {
    if let Some((before, quoted, after)) = split_blockquote(text) {
        return format!("{}{quoted}{}", inline(before, link), inline(after, link));
    }
    // A line with only `<p>` on it is an empty line.
    let text: String = text
        .split('\n')
        .map(|line| if line.trim() == "<p>" { "" } else { line })
        .collect::<Vec<_>>()
        .join("\n");
    let text = lists(&headings(&text.replace("<p> ", "").replace("<p>", "")));
    let text = text.replace("</p>", "");
    let mut out = String::with_capacity(text.len());
    let mut rest = text.as_str();
    loop {
        let tag = rest.find("{@");
        let anchor = find_tag(rest, "href=\"");
        let named = find_tag(rest, "id=\"");
        // The first of the three: a tag, a link or a named anchor.
        let next = [
            tag.map(|at| (at, 0, 0)),
            anchor.map(|(at, head)| (at, 1, head)),
            named.map(|(at, head)| (at, 2, head)),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|(at, ..)| *at);
        let Some((at, kind, head)) = next else { break };
        // `<pre>{@code …}</pre>` is a fenced block of code.
        if kind == 0
            && rest[..at].ends_with("<pre>")
            && rest[at..].starts_with("{@code")
            && let Some(end) = rest[at..].find("}</pre>")
        {
            let body = rest[at + "{@code".len()..at + end].trim_start_matches('\n');
            out.push_str(&plain(&rest[..at - "<pre>".len()]));
            rest = &rest[at + end + "}</pre>".len()..];
            // The fence ends its line, unless it ends the text.
            let close = if rest.trim().is_empty() { "```" } else { "```\n" };
            out.push_str(&format!("\n```java\n{}  \n{close}", body.trim_end()));
            continue;
        }
        out.push_str(&plain(&rest[..at]));
        if kind == 2 {
            // Where the Kotlin LSP leaves the text of a named anchor as it is.
            match named_anchor_len(&rest[at..], head) {
                Some(len) => {
                    out.push_str(&rest[at..at + len]);
                    rest = &rest[at + len..];
                }
                None => {
                    out.push_str(&rest[at..at + head]);
                    rest = &rest[at + head..];
                }
            }
            continue;
        }
        if kind == 1 {
            match anchor_at(&rest[at..], head, link) {
                Some((written, used)) => {
                    out.push_str(&written);
                    rest = &rest[at + used..];
                }
                None => {
                    out.push_str(&rest[at..at + head]);
                    rest = &rest[at + head..];
                }
            }
            continue;
        }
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
                // Whitespace that breaks the line stays outside the quotes.
                let broken = content
                    .chars()
                    .take_while(|c| c.is_whitespace())
                    .any(|c| c == '\n');
                let lead = &content[..content.len() - content.trim_start().len()];
                let content = if broken {
                    content.trim_start()
                } else {
                    content.strip_prefix(' ').unwrap_or(content)
                };
                if tag == "code" {
                    if broken {
                        out.push_str(lead);
                    }
                    out.push_str(&format!("`{}`", content.replace('\\', "\\\\")));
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
                // `{@link}` is in code font, `{@linkplain}` with a label is not.
                let display = match label {
                    Some(label) if tag == "link" => format!("`{label}`"),
                    Some(label) => label.to_owned(),
                    None => {
                        let written = reference.trim_start_matches('#').replace('#', ".");
                        // A type the file imports is named by its simple name.
                        match written.rsplit_once('.') {
                            Some((_, simple)) if (link.imported)(&written) => format!("`{simple}`"),
                            _ => format!("`{written}`"),
                        }
                    }
                };
                out.push_str(&spacing);
                let target = (link.target)(reference);
                match &target {
                    Some(target) => out.push_str(&format!("[{display}]({target})")),
                    None => out.push_str(&display),
                }
                // A line that ends with a linked `{@linkplain}` goes on after a space.
                if tag == "linkplain"
                    && target.is_some()
                    && let Some(following) = after[end + 1..].strip_prefix('\n')
                {
                    out.push(' ');
                    rest = following;
                    continue;
                }
            }
            _ => out.push_str(&rest[at..at + 2 + end + 1]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(&plain(rest));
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

    #[test]
    fn a_pre_tag_after_a_bare_star_has_one_space_and_a_param_line_after_a_tag_is_joined() {
        let none = |_: &str| None;
        let links = Links {
            target: &none,
            imported: &|_| false,
            relative: &none,
            owner: None,
            inherited: &[],
        };
        let text = javadoc(
            "/**\n * Text:\n *<pre>\n *   code\n *</pre>\n * @param p Compile {@code X}\n *   again\n */",
            &links,
        );
        assert!(text.contains("\n <pre>\n   code\n </pre>\n"), "{text}");
        assert!(text.contains("`X`    again"), "{text}");
    }
}
