//! What hover shows of a method of a JDK class, for a Kotlin file: the Java
//! header with what IntelliJ's external annotations say of it, then the
//! method as Kotlin sees it.

use crate::feature::semantic::Found;

use super::java_hover::{collapsed, is_jar_source, kotlin_type, method_header_in, method_kotlin, qualified_name};
use super::java_purity::returns_a_pure_value;

/// The header and the Kotlin signature of a JDK method, with what IntelliJ's
/// external annotations say of it: `@NonNls` and the like on lines above,
/// `@NotNull`/`@Nullable` before the return type, which also makes the
/// Kotlin return type `String` or `String?` where it is `String!`. A method
/// that only returns a field is `@Contract(pure = true)`, which IntelliJ
/// infers from its body. Parameters stand one to a line, each with its own
/// `@NotNull`/`@Nullable`. A `class_file` method is one of a decompiled class:
/// its types are written in full, and an interface method that has no body
/// gets the `public abstract` its class file has.
pub(super) fn annotated(
    snapshot: &crate::feature::semantic::Snapshot,
    found: &Found,
    owner: &Found,
    class_file: bool,
) -> Option<(String, String)> {
    let written = |text: &str| {
        if class_file { super::java_hover::qualified_types(snapshot, found, owner, text) } else { collapsed(text) }
    };
    let mut header = method_header_in(found.node, &written, true, true)?;
    // JLS 9.4: a method of an interface with no `default`, `static` or
    // `private` modifier and no body is implicitly `public` and `abstract`.
    if class_file && owner.node.kind == "interface_declaration" && found.node.child("body").is_none() {
        let words = super::java_hover::modifier_words(found.node);
        if !words.iter().any(|word| matches!(word.as_str(), "default" | "static" | "private")) {
            let missing: Vec<&str> =
                ["public", "abstract"].into_iter().filter(|word| !words.iter().any(|w| w == word)).collect();
            if !missing.is_empty() {
                header.insert_str(0, &format!("{} ", missing.join(" ")));
            }
        }
    }
    let mut kotlin = method_kotlin(found.node, owner, true)?;
    let parameters: Vec<(String, String)> = found
        .node
        .child("parameters")?
        .children
        .iter()
        .filter(|parameter| parameter.kind == "formal_parameter")
        .filter_map(|parameter| {
            Some((parameter.child("name")?.text.clone(), parameter.child("type")?.text.clone()))
        })
        .collect();
    let types: Vec<String> = parameters.iter().map(|(_, declared)| declared.clone()).collect();
    let mut annotations = qualified_name(snapshot, owner)
        .and_then(|class| super::jdk_annotations::of_method(&class, &found.name.text, &types))
        .unwrap_or_default();
    if !annotations
        .declaration
        .iter()
        .any(|written| written.starts_with("@Contract"))
        && returns_a_pure_value(found.node, owner.node)
    {
        annotations.declaration.push("@Contract(pure = true)".into());
    }
    // A library's own sources write `@NotNull` on the method: the Kotlin LSP
    // puts it on a line above, where the external ones go before the type.
    let own = annotations.nullness.is_none().then(|| source_nullness(found.node)).flatten();
    // A method that overrides one with `@NotNull` or `@Nullable` returns
    // it in Kotlin too (`toString(): String`), though the header does not
    // write it.
    let inherited = (annotations.nullness.is_none() && own.is_none())
        .then(|| inherited_nullness(snapshot, found))
        .flatten();
    if let Some((nullness, _)) = inherited
        && kotlin.contains("): ")
        && kotlin.ends_with('!')
    {
        kotlin.pop();
        if nullness == "@Nullable" {
            kotlin.push('?');
        }
    }
    // The Kotlin LSP also writes on a line above a JDK header what the
    // external annotations list for an overridden method
    // (`String.codePoints()`, from `CharSequence`).
    let listed_above = listed_in_jdk(found, inherited);
    if let Some(nullness) = own.or(listed_above) {
        annotations.declaration.push(nullness.into());
    }
    if let Some(nullness) = annotations.nullness.or(own) {
        if own.is_none() {
            let returned = written(&found.node.child("type")?.text);
            let at = header.find(&format!("{returned} {}(", found.name.text))?;
            header.insert_str(at, &format!("{nullness} "));
        }
        if kotlin.contains("): ") && kotlin.ends_with('!') {
            kotlin.pop();
            if nullness == "@Nullable" {
                kotlin.push('?');
            }
        }
    }
    if let Some(at) = kotlin.rfind("): ") {
        let returned = mutable_collection(&kotlin[at + 3..]);
        kotlin.truncate(at + 3);
        kotlin.push_str(&returned);
    }
    let removes_element = removes_element(snapshot, found, parameters.len());
    for (index, (name, declared)) in parameters.iter().enumerate() {
        let nullness = annotations.parameters.get(index).copied().flatten();
        if let Some(nullness) = nullness {
            let line = format!("    {} {name}", written(declared));
            header = header.replacen(&line, &format!("    {nullness} {}", line.trim_start()), 1);
        }
        let platform = kotlin_type(declared);
        let mut shown = mutable_collection(&platform);
        if removes_element && declared == "Object" {
            shown = "E".to_owned();
        }
        if nullness.is_some() {
            shown = shown.trim_end_matches('!').to_owned();
        }
        kotlin = kotlin.replacen(&format!("{name}: {platform}"), &format!("{name}: {shown}"), 1);
    }
    // The Kotlin LSP leaves `synchronized` out of a Java header: it is not
    // part of the signature.
    if let Some(at) = header.find("synchronized ")
        && header.find('(').is_none_or(|open| at < open)
    {
        header.replace_range(at..at + "synchronized ".len(), "");
    }
    for written in annotations.declaration.iter().rev() {
        header.insert_str(0, &format!("{written} \n"));
    }
    Some((header, kotlin))
}

/// The `inherited` nullness a method of a JDK class takes from a listed
/// external annotation.
fn listed_in_jdk(method: &Found<'_>, inherited: Option<(&'static str, bool)>) -> Option<&'static str> {
    inherited
        .filter(|(_, listed)| *listed && method.file.library && !is_jar_source(method.file))
        .map(|(nullness, _)| nullness)
}

/// The `@NotNull` or `@Nullable` of the nearest method `method` overrides
/// that has one, in the external annotations of the JDK or in its source,
/// and whether the external annotations list it.
fn inherited_nullness(snapshot: &crate::feature::semantic::Snapshot, method: &Found<'_>) -> Option<(&'static str, bool)> {
    let mut level = vec![method.clone()];
    for _ in 0..8 {
        level = level
            .iter()
            .flat_map(|below| [snapshot.specified_by(below), snapshot.overridden_in_class(below)])
            .flatten()
            .collect();
        if level.is_empty() {
            return None;
        }
        for above in &level {
            let written = source_nullness(above.node).map(|nullness| (nullness, false));
            if let Some(nullness) = written.or_else(|| external_nullness(snapshot, above)) {
                return Some(nullness);
            }
        }
    }
    None
}

/// `comment`, the Javadoc of `method`, with the `@return` of the nearest
/// method it overrides added where it has none of its own: the Kotlin LSP
/// shows a method's inherited `**Returns:**` as it does its description.
pub(super) fn with_inherited_return(
    snapshot: &crate::feature::semantic::Snapshot,
    method: &Found<'_>,
    comment: &str,
) -> Option<String> {
    let returns_nothing = method.node.child("type").is_none_or(|written| written.text == "void");
    if returns_nothing
        || comment.contains("@return")
        || comment.contains("{@return")
        || snapshot.javadoc_comment(method) != Some(comment)
    {
        return None;
    }
    let mut level = vec![method.clone()];
    for _ in 0..8 {
        level = level
            .iter()
            .flat_map(|below| [snapshot.specified_by(below), snapshot.overridden_in_class(below)])
            .flatten()
            .collect();
        for above in &level {
            if let Some(text) = snapshot.javadoc_comment(above).and_then(return_tag) {
                let body = comment.trim_end().strip_suffix("*/")?.trim_end();
                return Some(format!("{body}\n * @return {text}\n */"));
            }
        }
        if level.is_empty() {
            break;
        }
    }
    None
}

/// The text of the `@return` tag of a Javadoc comment, on one line.
fn return_tag(comment: &str) -> Option<String> {
    // `{@return X}` says the same as a `@return X` tag.
    if let Some(at) = comment.find("{@return ") {
        let rest = &comment[at + "{@return ".len()..];
        let mut depth = 1;
        let end = rest.char_indices().find_map(|(index, character)| {
            match character {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(index)
        })?;
        let words: Vec<&str> = rest[..end]
            .lines()
            .map(|line| line.trim().trim_start_matches('*').trim())
            .filter(|line| !line.is_empty())
            .collect();
        return Some(words.join(" ")).filter(|text| !text.is_empty());
    }
    let mut lines = comment.lines().map(|line| {
        line.trim().trim_end_matches("*/").trim_start_matches("/**").trim_start_matches('*').trim()
    });
    let first = lines.by_ref().find_map(|line| line.strip_prefix("@return"))?;
    let mut text = first.trim().to_owned();
    for line in lines.take_while(|line| !line.starts_with('@')) {
        if !line.is_empty() {
            text.push(' ');
            text.push_str(line);
        }
    }
    Some(text).filter(|text| !text.is_empty())
}

/// What the external annotations say of the return type of a JDK method,
/// and `false` for what IntelliJ takes without a listed entry.
fn external_nullness(snapshot: &crate::feature::semantic::Snapshot, method: &Found<'_>) -> Option<(&'static str, bool)> {
    if !method.file.library || is_jar_source(method.file) {
        return None;
    }
    let owner = snapshot.owner_of(method)?;
    let parameters: Vec<String> = method
        .node
        .child("parameters")?
        .children
        .iter()
        .filter_map(declared_type)
        .collect();
    let class = qualified_name(snapshot, &owner)?;
    // IntelliJ takes `Object.toString()` as `@NotNull` though the external
    // annotations do not list it, so every override of it returns `String`.
    if class == "java.lang.Object" && method.name.text == "toString" && parameters.is_empty() {
        return Some(("@NotNull", false));
    }
    let nullness = super::jdk_annotations::of_method(&class, &method.name.text, &parameters)?.nullness?;
    Some((nullness, true))
}

/// The return type `written` of a method of a library's own source as the
/// Kotlin LSP writes it where the method itself carries `@NotNull` (`String`)
/// or `@Nullable` (`String?`) in place of the platform type (`String!`).
pub(super) fn source_return_type(method: &crate::parser::Syn, written: &str) -> String {
    let Some(bare) = written.strip_suffix('!') else {
        return written.to_owned();
    };
    match source_nullness(method) {
        Some("@Nullable") => format!("{bare}?"),
        Some(_) => bare.to_owned(),
        None => written.to_owned(),
    }
}

/// The `@NotNull` or `@Nullable` a method's own modifiers write.
fn source_nullness(method: &crate::parser::Syn) -> Option<&'static str> {
    let written = method.first("modifiers")?;
    written.children.iter().find_map(|modifier| match modifier.text.as_str() {
        "@NotNull" => Some("@NotNull"),
        "@Nullable" => Some("@Nullable"),
        _ => None,
    })
}

/// A Java collection type as Kotlin writes it where it can be either the
/// read-only or the mutable one: `List<*>!` is `(Mutable)List<*>!`.
pub(super) fn mutable_collection(platform: &str) -> String {
    let name = platform.split('<').next().unwrap_or(platform).trim_end_matches('!');
    if name == "MutableIterator" {
        return format!("(Mutable)Iterator{}", &platform["MutableIterator".len()..]);
    }
    if matches!(name, "List" | "Set" | "Collection" | "Map" | "Iterable" | "ListIterator") {
        // A `? super T` argument only takes a mutable collection.
        if platform[name.len()..].starts_with("<in ") {
            return format!("Mutable{platform}");
        }
        format!("(Mutable){platform}")
    } else {
        platform.to_owned()
    }
}

/// Whether the method is `remove(Object)` of a collection: Kotlin maps it
/// to `remove(element: E)`, so its parameter is `E`, not `Any!`.
fn removes_element(snapshot: &crate::feature::semantic::Snapshot, found: &Found, count: usize) -> bool {
    count == 1
        && found.name.text == "remove"
        && snapshot
            .specified_by(found)
            .and_then(|specified| snapshot.owner_of(&specified))
            .is_some_and(|owner| {
                matches!(
                    owner.name.text.as_str(),
                    "Collection" | "List" | "Set" | "Queue" | "Deque" | "SequencedCollection"
                )
            })
}

/// A link to the place `found` is written at: in the JDK's sources or a
/// library's jar, else where the file is.
pub(super) fn link_to(snapshot: &crate::feature::semantic::Snapshot, home: &str, found: &Found<'_>) -> Option<String> {
    super::java_hover::place(
        snapshot,
        home,
        found.file,
        found.name.start.line,
        found.name.start.column,
    )
    .or_else(|| {
        let json = format!(
            "[\"{}\",{},{}]",
            found.file.uri, found.name.start.line, found.name.start.column
        );
        Some(format!(
            "command:jetbrains.navigateToLocation?{}",
            super::java_hover::encode(&json)
        ))
    })
}

/// `**Specified by:**` or `**Overrides:**`, a link to the method of
/// `overridden` and to its type, as the Kotlin LSP writes them.
pub(super) fn inherited_block(snapshot: &crate::feature::semantic::Snapshot, home: &str, label: &str, overridden: Option<Found<'_>>) -> Option<String> {
    let overridden = overridden?;
    let owner = snapshot.owner_of(&overridden)?;
    let kind = if owner.node.kind == "interface_declaration" {
        "interface"
    } else {
        "class"
    };
    Some(format!(
        "**{label}:**\n[`{}`]({}) in {kind} [`{}`]({})",
        overridden.name.text,
        link_to(snapshot, home, &overridden)?,
        owner.name.text,
        link_to(snapshot, home, &owner)?
    ))
}

/// The `**Specified by:**` and `**Overrides:**` blocks of a method.
pub(super) fn inherited_blocks(snapshot: &crate::feature::semantic::Snapshot, home: &str, method: &Found<'_>) -> Vec<String> {
    if method.node.kind != "method_declaration" {
        return Vec::new();
    }
    [
        inherited_block(snapshot, home, "Specified by", snapshot.specified_by(method)),
        inherited_block(snapshot, home, "Overrides", snapshot.overridden_in_class(method)),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The method whose Javadoc a method with none of its own shows, and the
/// lines the Kotlin LSP writes above it: `**From interface:**` and a link to
/// the type it is written in.
pub(super) fn inherited_documentation<'a>(
    snapshot: &'a crate::feature::semantic::Snapshot,
    home: &str,
    method: &Found<'a>,
) -> Option<(Found<'a>, String)> {
    let up = snapshot.documented_overridden(method)?;
    let owner = snapshot.owner_of(&up)?;
    let kind = if owner.node.kind == "interface_declaration" { "interface" } else { "class" };
    let lead = format!("**From {kind}:**\n[`{}`]({})  ", owner.name.text, link_to(snapshot, home, &owner)?);
    Some((up, lead))
}

/// `**Specified by:**` and a link to the interface method a method of a
/// library implements, and to the interface, as the Kotlin LSP writes them
/// under the Java header.
pub(super) fn specified_section(snapshot: &crate::feature::semantic::Snapshot, home: &str, method: &Found<'_>) -> String {
    inherited_block(snapshot, home, "Specified by", snapshot.specified_by(method))
        .map(|block| format!("\n{block}\n"))
        .unwrap_or_default()
}


/// How the Kotlin LSP ends the return type `written` (platform type, `String!`)
/// of a method of a JDK class in a completion list: `@NotNull` in the
/// external annotations makes it `String`, `@Nullable` `String?`, and a
/// method they do not list keeps its `!` (`LocalDate!`).
pub(super) fn jdk_return_type(
    snapshot: &crate::feature::semantic::Snapshot,
    owner: &Found,
    method: &crate::parser::Syn,
    written: &str,
) -> String {
    jdk_return_annotated(snapshot, owner, method, written).0
}

/// [`jdk_return_type`] and the type annotations the external annotations
/// put before it (`@Unmodifiable`, `@UnmodifiableView`: `TYPE_USE`
/// annotations, which Kotlin writes in front of the type).
fn jdk_return_annotated(
    snapshot: &crate::feature::semantic::Snapshot,
    owner: &Found,
    method: &crate::parser::Syn,
    written: &str,
) -> (String, Option<String>) {
    let Some(bare) = written.strip_suffix('!') else {
        return (written.to_owned(), None);
    };
    if !owner.file.library || is_jar_source(owner.file) {
        return (written.to_owned(), None);
    }
    let parameters: Vec<String> = method
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter_map(declared_type)
                .collect()
        })
        .unwrap_or_default();
    let Some(name) = method.child("name") else {
        return (written.to_owned(), None);
    };
    let Some(found) = qualified_name(snapshot, owner)
        .and_then(|class| super::jdk_annotations::of_method(&class, &name.text, &parameters))
    else {
        return (written.to_owned(), None);
    };
    let on_type = found.declaration.iter().find(|text| text.starts_with("@Unmodifiable")).cloned();
    // An entry that says nothing of the return type (`String.codePoints()`
    // has only `@Contract`) leaves it to the overridden method's.
    let nullness = found.nullness.or_else(|| {
        let method = Found { file: owner.file, node: method, name, bindings: Default::default() };
        listed_in_jdk(&method, inherited_nullness(snapshot, &method))
    });
    let returned = match nullness {
        Some("@Nullable") => format!("{bare}?"),
        Some(_) => bare.to_owned(),
        None => written.to_owned(),
    };
    let returned = not_null_arguments(&returned, &found.not_null_arguments);
    let returned = if nullness.is_some() { flexible_array(&returned) } else { returned };
    (returned, on_type)
}

/// `Array<File!>?` of an annotated JDK method as the Kotlin LSP writes it:
/// a Java array stays of either variance,
/// `(Array<File!>?..Array<out File!>?)`. Another type is left as it is.
fn flexible_array(returned: &str) -> String {
    let (array, mark) = match returned.strip_suffix('?') {
        Some(array) => (array, "?"),
        None => (returned, ""),
    };
    match array.strip_prefix("Array<") {
        Some(elements) => format!("({array}{mark}..Array<out {elements}{mark})"),
        None => returned.to_owned(),
    }
}

/// `Comparator<T!>` as `Comparator<T & Any>` where the external annotations
/// make type argument 1 `@NotNull` (`arguments` count from 1).
fn not_null_arguments(returned: &str, arguments: &[usize]) -> String {
    let (base, listed) = super::inference::split_type(returned);
    let mut shown: Vec<String> = listed.iter().map(|argument| (*argument).to_owned()).collect();
    for number in arguments {
        if let Some(argument) = shown.get_mut(number.wrapping_sub(1))
            && let Some(plain) = argument.strip_suffix('!')
        {
            *argument = format!("{plain} & Any");
        }
    }
    if arguments.is_empty() || shown.is_empty() {
        return returned.to_owned();
    }
    format!("{base}<{}>", shown.join(", "))
}

/// The type of the field `name` of a JDK class as the Kotlin LSP lists it
/// when the external annotations make a raw generic type read-only
/// (`@Unmodifiable List`): the range of its arguments, as
/// `(@Unmodifiable List<Any?>..@Unmodifiable List<*>)`. `written` is the
/// type as listed without it.
pub(super) fn jdk_static_field_type(
    snapshot: &crate::feature::semantic::Snapshot,
    owner: &Found,
    name: &str,
    written: &str,
) -> String {
    let Some(base) = written.strip_suffix('!').filter(|base| !base.contains('<')) else {
        return written.to_owned();
    };
    if !owner.file.library || is_jar_source(owner.file) {
        return written.to_owned();
    }
    let Some(annotation) = qualified_name(snapshot, owner)
        .and_then(|class| super::jdk_annotations::of_field(&class, name))
        .and_then(|found| found.declaration.into_iter().find(|text| text.starts_with("@Unmodifiable")))
    else {
        return written.to_owned();
    };
    let arguments = snapshot
        .type_named(base, owner.file)
        .map_or(0, |class| crate::feature::semantic::type_parameter_names(class.node).len());
    if arguments == 0 {
        return written.to_owned();
    }
    let join = |each: &str| vec![each; arguments].join(", ");
    format!("({annotation} {base}<{}>..{annotation} {base}<{}>)", join("Any?"), join("*"))
}

/// A static method of a JDK class as the Kotlin LSP lists it after the class
/// name: its parameters and return type through the external annotations
/// (`!` off `@NotNull`), and the collections Kotlin maps written as
/// `(Mutable)List<*>`, as hover writes them.
pub(super) fn jdk_static_signature(
    snapshot: &crate::feature::semantic::Snapshot,
    owner: &Found,
    method: &crate::parser::Syn,
    detail: &str,
    description: &str,
) -> (String, String) {
    let detail = jdk_parameters(snapshot, owner, method, detail, &|text| text.to_owned(), true);
    // A bound that is a type variable of the method is a platform type:
    // `Comparable<in T!>`, `Collection<out T!>`; a class bound is not.
    let variables: super::inference::Written = crate::feature::semantic::type_parameter_names(method)
        .into_iter()
        .map(|name| (name, String::new()))
        .collect();
    let detail = super::completion::platform_variances(&detail, &variables);
    let (returned, on_type) = jdk_return_annotated(snapshot, owner, method, description);
    if !owner.file.library || is_jar_source(owner.file) {
        return (detail, returned);
    }
    // Kotlin reads `@Unmodifiable List` as a read-only `List`.
    let returned = match on_type {
        Some(annotation) => format!("{annotation} {returned}"),
        None => mutable_collection(&returned),
    };
    let mut shown = String::new();
    let mut depth = 0;
    let mut start = 0;
    let inner = detail.strip_prefix('(').and_then(|text| text.strip_suffix(')')).unwrap_or("");
    let mut pieces = Vec::new();
    for (at, character) in inner.char_indices() {
        match character {
            '<' | '(' => depth += 1,
            '>' | ')' => depth -= 1,
            ',' if depth == 0 => {
                pieces.push(&inner[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    pieces.push(&inner[start..]);
    for (index, piece) in pieces.iter().enumerate() {
        if index > 0 {
            shown.push(',');
        }
        match piece.split_once(": ") {
            Some((name, type_)) => shown.push_str(&format!("{name}: {}", mutable_collection(type_))),
            None => shown.push_str(piece),
        }
    }
    (format!("({shown})"), returned)
}

/// The type of a parameter as the external annotations name it: `T...` for
/// a varargs parameter.
fn declared_type(parameter: &crate::parser::Syn) -> Option<String> {
    match parameter.kind.as_str() {
        "formal_parameter" => Some(parameter.child("type")?.text.clone()),
        "spread_parameter" => {
            let (written, _) = parameter.text.rsplit_once("...")?;
            let words: Vec<&str> = written
                .split_whitespace()
                .filter(|word| !word.starts_with('@') && *word != "final")
                .collect();
            Some(format!("{}...", words.join(" ")))
        }
        _ => None,
    }
}

/// `detail`, the parameters of a JDK method as completion lists them
/// (`(p0: Path!)`), run through `show` (type arguments written in, platform
/// variances), with every `!` off each parameter the external annotations
/// make `@NotNull` (`(p0: Path)`, `Predicate<in Layer>`) and a `?` on each
/// `@Nullable` one. `inner_platform`: only the `!` that ends the parameter
/// goes, not those of its type arguments (a static method's `<in T!>`).
pub(super) fn jdk_parameters(
    snapshot: &crate::feature::semantic::Snapshot,
    owner: &Found,
    method: &crate::parser::Syn,
    detail: &str,
    show: &dyn Fn(&str) -> String,
    inner_platform: bool,
) -> String {
    let shown_detail = non_null_by_package(snapshot, owner, method, show(detail), show);
    if !owner.file.library || is_jar_source(owner.file) {
        return shown_detail;
    }
    let (Some(name), Some(parameters)) = (method.child("name"), method.child("parameters")) else {
        return shown_detail;
    };
    let formal: Vec<&crate::parser::Syn> = parameters
        .children
        .iter()
        .filter(|parameter| matches!(parameter.kind.as_str(), "formal_parameter" | "spread_parameter"))
        .collect();
    let types: Vec<String> = formal.iter().copied().filter_map(declared_type).collect();
    let Some(found) = qualified_name(snapshot, owner)
        .and_then(|class| super::jdk_annotations::of_method(&class, &name.text, &types))
    else {
        return shown_detail;
    };
    let mut detail = shown_detail;
    for (index, parameter) in formal.iter().enumerate() {
        let Some(nullness) = found.parameters.get(index).copied().flatten() else {
            continue;
        };
        if parameter.kind == "spread_parameter" {
            continue;
        }
        let (Some(written), Some(declared)) = (parameter.child("name"), parameter.child("type"))
        else {
            continue;
        };
        let platform = kotlin_type(&declared.text);
        for label in [format!("p{index}"), written.text.clone()] {
            let from = show(&format!("{label}: {platform}"));
            if !from.contains('!') {
                continue;
            }
            if detail.contains(&from) {
                // A static method keeps the `!` of its type arguments.
                let bare = if inner_platform {
                    from.strip_suffix('!').unwrap_or(&from).to_owned()
                } else {
                    from.replace('!', "")
                };
                let shown = if nullness == "@Nullable" && from.ends_with('!') {
                    format!("{bare}?")
                } else {
                    bare
                };
                detail = detail.replacen(&from, &shown, 1);
                break;
            }
        }
    }
    detail
}

/// The annotations of a package that make each Java parameter without a
/// nullness annotation of its own non-null: Spring's, the JSR-305 one and
/// JSpecify's.
const NON_NULL_PACKAGE_ANNOTATIONS: &[&str] =
    &["NonNullApi", "ParametersAreNonnullByDefault", "NullMarked"];

/// Whether the text of a `package-info.java` puts one of
/// [`NON_NULL_PACKAGE_ANNOTATIONS`] on its package. Comments do not count.
fn package_is_non_null(text: &str) -> bool {
    let mut code = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(['/', '"']) {
        code.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with("/*") {
            rest = rest.find("*/").map_or("", |end| &rest[end + 2..]);
        } else if rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
        } else {
            code.push_str(&rest[..1]);
            rest = &rest[1..];
        }
    }
    code.push_str(rest);
    let Some(at) = code.find("package ") else {
        return false;
    };
    code[..at].split('@').skip(1).any(|annotation| {
        let name: String = annotation
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, '_' | '.'))
            .collect();
        let name = name.rsplit('.').next().unwrap_or_default();
        NON_NULL_PACKAGE_ANNOTATIONS.contains(&name)
    })
}

/// `detail` with the `!` off each parameter of `method` that its package
/// makes non-null (`other: Status`), as the Kotlin LSP lists it. A parameter
/// with a nullness annotation of its own, and the type arguments, keep theirs.
fn non_null_by_package(
    snapshot: &crate::feature::semantic::Snapshot,
    owner: &Found,
    method: &crate::parser::Syn,
    detail: String,
    show: &dyn Fn(&str) -> String,
) -> String {
    if !detail.contains('!') {
        return detail;
    }
    let Some(parameters) = method.child("parameters") else {
        return detail;
    };
    let Ok(info) = owner.file.uri.join("package-info.java") else {
        return detail;
    };
    let Some(file) = snapshot.file(&info).or_else(|| snapshot.read_library_at(&info)) else {
        return detail;
    };
    if !package_is_non_null(&file.text) {
        return detail;
    }
    let mut detail = detail;
    for parameter in parameters.children.iter().filter(|parameter| parameter.kind == "formal_parameter") {
        let (Some(written), Some(declared)) = (parameter.child("name"), parameter.child("type")) else {
            continue;
        };
        let own = parameter
            .text
            .split_whitespace()
            .any(|word| word.starts_with('@') && word.contains("Null"));
        if own {
            continue;
        }
        let from = show(&format!("{}: {}", written.text, kotlin_type(&declared.text)));
        if let Some(bare) = from.strip_suffix('!')
            && detail.contains(&from)
        {
            detail = detail.replacen(&from, bare, 1);
        }
    }
    detail
}

/// `**Throws:**` and a link to each exception a method of a library
/// declares, as the Kotlin LSP writes them under the Java header.
pub(super) fn thrown_section(snapshot: &crate::feature::semantic::Snapshot, home: &str, method: &Found) -> String {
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
            let link = super::java_hover::place(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_package_annotation_makes_parameters_non_null() {
        assert!(package_is_non_null("@NonNullApi\npackage com.demo;\n"));
        assert!(package_is_non_null("@org.springframework.lang.NonNullApi\npackage com.demo;"));
        assert!(package_is_non_null("/** The package. */\n@javax.annotation.ParametersAreNonnullByDefault\npackage a;"));
        assert!(!package_is_non_null("/** @NonNullApi package */\npackage com.demo;"));
        assert!(!package_is_non_null("@Deprecated\npackage com.demo;"));
    }

    #[test]
    fn an_annotated_array_is_of_either_variance() {
        assert_eq!(flexible_array("Array<File!>?"), "(Array<File!>?..Array<out File!>?)");
        assert_eq!(flexible_array("Array<String!>"), "(Array<String!>..Array<out String!>)");
        assert_eq!(flexible_array("ByteArray?"), "ByteArray?");
    }

    #[test]
    fn a_not_null_type_argument_is_not_nullable() {
        assert_eq!(not_null_arguments("Comparator<T!>", &[1]), "Comparator<T & Any>");
        assert_eq!(not_null_arguments("Comparator<T!>", &[]), "Comparator<T!>");
    }
}
