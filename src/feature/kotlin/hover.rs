//! What hover shows of a Kotlin declaration, as the Kotlin LSP writes it:
//! the declaration's header (`infix fun <T> Builder<T>.isNotNull(): …`)
//! and, above it, its KDoc.
//!
//! The header is rendered from the declaration as the grammar parses it
//! (not the Java-shaped tree the semantic layer reads), so a nullable type,
//! a modifier or an annotation is written as the source has it.

use super::kdoc;
use crate::feature::semantic::{Bindings, Found, Snapshot, imports, leading_annotations, path_to};
use crate::language::Language;
use crate::parser::Syn;
use crate::parser::kotlin::{SOURCE_RETENTION, bodiless_annotations, raw_tree};

/// A declaration of the raw tree, with what is above and around it.
pub(super) struct Declaration<'t> {
    pub node: &'t Syn,
    /// How many lines the tree the declaration is read from lies below the
    /// file's first: a declaration parsed on its own begins at line 0.
    pub line_shift: u32,
    /// The nodes from the root down to the declaration's parent.
    pub parents: Vec<&'t Syn>,
}

impl<'t> Declaration<'t> {
    /// The siblings above the declaration that are annotations the grammar
    /// leaves outside it (`@Target(…)` on a line of its own), nearest last.
    pub fn leading_annotations(&self) -> Vec<&'t Syn> {
        let Some(parent) = self.parents.last() else {
            return Vec::new();
        };
        leading_annotations(parent, self.node)
    }

    /// The comment written above the declaration, if it is KDoc.
    pub fn comment(&self) -> Option<&'t Syn> {
        let parent = self.parents.last()?;
        let at = parent
            .children
            .iter()
            .position(|child| std::ptr::eq(child, self.node))?;
        let above = at.checked_sub(self.leading_annotations().len() + 1)?;
        let comment = parent.children.get(above)?;
        (comment.kind == "block_comment" && comment.text.starts_with("/**")).then_some(comment)
    }
}

const DECLARATIONS: &[&str] = &[
    "class_declaration",
    "object_declaration",
    "companion_object",
    "function_declaration",
    "property_declaration",
    "class_parameter",
    "parameter",
    "type_parameter",
    "enum_entry",
    "type_alias",
];

/// The identifier a declaration is named by.
fn name_of(node: &Syn) -> Option<&Syn> {
    match node.kind.as_str() {
        "property_declaration" => node
            .first("variable_declaration")
            .and_then(|declared| declared.first("identifier")),
        "class_declaration" | "object_declaration" | "function_declaration" | "type_alias" => {
            node.child("name").or_else(|| node.first("identifier"))
        }
        "companion_object" => node.child("name"),
        "class_parameter" | "parameter" | "type_parameter" | "enum_entry"
        | "variable_declaration" => node.first("identifier"),
        _ => None,
    }
}

/// The declaration of the raw tree named by the identifier starting at `at`.
pub(super) fn declaration_at(root: &Syn, at: crate::parser::Position) -> Option<Declaration<'_>> {
    fn descend<'t>(
        node: &'t Syn,
        at: crate::parser::Position,
        parents: &mut Vec<&'t Syn>,
    ) -> Option<Declaration<'t>> {
        let loop_variable = node.kind == "variable_declaration"
            && parents.last().is_some_and(|parent| parent.kind == "for_statement");
        if (DECLARATIONS.contains(&node.kind.as_str()) || loop_variable)
            && name_of(node).is_some_and(|name| name.start == at)
        {
            return Some(Declaration {
                node,
                line_shift: 0,
                parents: parents.clone(),
            });
        }
        if node.start > at || node.end < at {
            return None;
        }
        parents.push(node);
        let found = node
            .children
            .iter()
            .find_map(|child| descend(child, at, parents));
        parents.pop();
        found
    }
    descend(root, at, &mut Vec::new())
}

/// The header and the documentation hover shows for `found`.
pub(super) fn hover_parts(
    snapshot: &Snapshot,
    found: &Found<'_>,
) -> Option<(String, Option<String>)> {
    if found.file.language != Language::Kotlin {
        return None;
    }
    let raw = raw_tree(&found.file.text)?;
    let declaration = declaration_at(&raw, found.name.start)?;
    let header = header(snapshot, found, &declaration)?;
    let documentation = declaration
        .comment()
        .map(|comment| kdoc::markdown(snapshot, found, &declaration, &comment.text))
        .filter(|text| !text.is_empty())
        .or_else(|| property_tag_documentation(snapshot, found, &declaration))
        .or_else(|| inherited_documentation(snapshot, found, &declaration))
        .or_else(|| parameter_documentation(snapshot, found, &declaration));
    Some((header, documentation))
}

/// What the KDoc of a function says of one of its parameters (`@param`).
fn parameter_documentation(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
) -> Option<String> {
    if declaration.node.kind != "parameter" {
        return None;
    }
    let at = declaration
        .parents
        .iter()
        .rposition(|parent| parent.kind == "function_declaration")?;
    // Only a parameter of the function itself, not of a lambda inside it.
    if declaration.parents[at + 1..]
        .iter()
        .any(|parent| parent.kind != "function_value_parameters")
    {
        return None;
    }
    let function = Declaration {
        node: declaration.parents[at],
        line_shift: declaration.line_shift,
        parents: declaration.parents[..at].to_vec(),
    };
    let comment = function.comment()?;
    let name = name_of(declaration.node)?;
    kdoc::tag_text(snapshot, found, &function, &comment.text, "param", &name.text)
}

/// What the KDoc of the class says of one of its properties (`@property`):
/// a property of the class body, or a constructor `val` / `var`.
fn property_tag_documentation(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
) -> Option<String> {
    let node = declaration.node;
    let (above, owner_at) = match node.kind.as_str() {
        "property_declaration" => {
            let [.., owner, body] = declaration.parents.as_slice() else {
                return None;
            };
            if body.kind != "class_body" {
                return None;
            }
            (*owner, declaration.parents.len() - 2)
        }
        "class_parameter" => {
            if node.first("val").is_none() && node.first("var").is_none() {
                return None;
            }
            let at = declaration
                .parents
                .iter()
                .rposition(|parent| parent.kind == "class_declaration")?;
            (declaration.parents[at], at)
        }
        _ => return None,
    };
    if !matches!(above.kind.as_str(), "class_declaration" | "object_declaration") {
        return None;
    }
    let owner = Declaration {
        node: above,
        line_shift: declaration.line_shift,
        parents: declaration.parents[..owner_at].to_vec(),
    };
    let comment = owner.comment()?;
    let name = name_of(node)?;
    // A `val` of the constructor is also told of by the class's `@param`.
    let tagged = |tag| kdoc::tag_text(snapshot, found, &owner, &comment.text, tag, &name.text);
    tagged("property").or_else(|| (node.kind == "class_parameter").then(|| tagged("param")).flatten())
}

/// The KDoc of what an `override` without one of its own overrides: the
/// first of the supertypes' members of that name that has one.
fn inherited_documentation(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
) -> Option<String> {
    if !matches!(
        declaration.node.kind.as_str(),
        "function_declaration" | "property_declaration"
    ) || !modifiers_with(declaration.node, &[], found.file.library)
        .words
        .iter()
        .any(|word| word == "override")
    {
        return None;
    }
    let owner = snapshot.enclosing(found.file, found.node.start)?;
    let family = snapshot.with_supertypes(&owner);
    for above in family.iter().skip(1) {
        let mut same = Vec::new();
        snapshot.members_of_named(above, &found.name.text, &mut same);
        super::overloads::keep_overloads_of_signature(&mut same, declaration.node);
        for member in same {
            if let Some((_, Some(documentation))) = hover_parts(snapshot, &member) {
                return Some(documentation);
            }
        }
    }
    None
}

/// What the Kotlin LSP writes of a declaration.
fn header(snapshot: &Snapshot, found: &Found<'_>, declaration: &Declaration<'_>) -> Option<String> {
    let node = declaration.node;
    let library = found.file.library;
    match node.kind.as_str() {
        "function_declaration" => Some(function(snapshot, found, declaration, library)),
        "property_declaration" => Some(property(snapshot, found, declaration, library)),
        "class_declaration" | "object_declaration" | "companion_object" => {
            Some(class(snapshot, found, declaration, library))
        }
        "class_parameter" => Some(class_parameter(node, false)),
        "parameter" => Some(with_outer_types(
            snapshot,
            found,
            declaration,
            &parameter(node, &[]),
        )),
        "variable_declaration" => loop_variable(snapshot, found, node),
        "type_parameter" => Some(type_parameter(node, kotlin_any(snapshot, found))),
        "enum_entry" => Some(name_of(node)?.text.clone()),
        "type_alias" => Some(type_alias(declaration, library)),
        _ => None,
    }
}

/// `val item: T` of the variable of `for (item in items)`: the type it is
/// written with, or the one the iterated value gives it.
fn loop_variable(snapshot: &Snapshot, found: &Found<'_>, node: &Syn) -> Option<String> {
    let name = name_of(node)?;
    let written = node
        .children
        .iter()
        .find(|child| is_type_node(child))
        .map(type_text)
        .or_else(|| {
            snapshot
                .type_of_declaration(found)
                .map(|inferred| inferred.written())
        });
    Some(match written {
        Some(written) => format!("val {}: {written}", name.text),
        None => format!("val {}", name.text),
    })
}

/// Annotations and modifiers written in front of a declaration.
pub(super) struct Modifiers {
    /// One per line, `@Name` with no arguments.
    pub annotations: Vec<String>,
    /// Each modifier keyword, in the order written.
    pub words: Vec<String>,
}

fn modifiers_of(node: &Syn, library: bool) -> Modifiers {
    modifiers_with(node, &[], library)
}

/// The modifiers of `node`, after the annotations `leading` it as siblings.
pub(super) fn modifiers_with(node: &Syn, leading: &[&Syn], library: bool) -> Modifiers {
    let mut annotations = Vec::new();
    let mut words = Vec::new();
    for expression in leading {
        for annotation in expression
            .walk()
            .into_iter()
            .filter(|inner| inner.kind == "annotation")
        {
            if let Some(written) = annotation_name(annotation)
                && !(library && SOURCE_RETENTION.contains(&written.as_str()))
            {
                annotations.push(library_annotation(&written, library));
            }
        }
    }
    if let Some(modifiers) = node.first("modifiers") {
        collect_modifiers(modifiers, library, &mut annotations, &mut words);
    }
    Modifiers { annotations, words }
}

fn collect_modifiers(
    modifiers: &Syn,
    library: bool,
    annotations: &mut Vec<String>,
    words: &mut Vec<String>,
) {
    for modifier in &modifiers.children {
        match modifier.kind.as_str() {
            "annotation" => {
                if let Some(written) = annotation_name(modifier)
                    && !(library && SOURCE_RETENTION.contains(&written.as_str()))
                {
                    annotations.push(library_annotation(&written, library));
                }
            }
            "comment" | "block_comment" | "line_comment" => {}
            _ => {
                let mut leaves = Vec::new();
                leaf_words(modifier, &mut leaves);
                words.extend(leaves);
            }
        }
    }
}

/// `@Name` as the Kotlin LSP writes it. A library is read through its class
/// files, where `@JvmField` sits on the backing field: `@field:JvmField`.
fn library_annotation(written: &str, library: bool) -> String {
    if library && written == "JvmField" {
        return format!("@field:{written}");
    }
    format!("@{written}")
}

pub(super) fn leaf_words(node: &Syn, words: &mut Vec<String>) {
    if node.children.is_empty() {
        words.push(node.text.clone());
        return;
    }
    for child in &node.children {
        leaf_words(child, words);
    }
}

/// `Name` of `@pkg.Name(args)` or `@Name`.
fn annotation_name(annotation: &Syn) -> Option<String> {
    let user_type = annotation
        .walk()
        .into_iter()
        .find(|node| node.kind == "user_type")?;
    let name = user_type
        .children
        .iter()
        .rfind(|child| child.kind == "identifier")?;
    // `@file:JvmName` and the like name no declaration.
    Some(name.text.clone())
}

/// An `override` is open where nothing says `final` and the class around
/// it can be inherited from: the Kotlin LSP writes the `open`.
fn open_by_override(modifiers: &mut Modifiers, declaration: &Declaration<'_>) {
    let has = |word: &str| modifiers.words.iter().any(|written| written == word);
    if !has("override") || has("final") || has("open") || has("abstract") {
        return;
    }
    let inherited_from = declaration
        .parents
        .iter()
        .rev()
        .find(|node| node.kind == "class_declaration")
        .and_then(|class| class.first("modifiers"))
        .is_some_and(|written| {
            let mut words = Vec::new();
            leaf_words(written, &mut words);
            words
                .iter()
                .any(|word| word == "open" || word == "abstract")
        });
    if inherited_from {
        modifiers.words.push("open".to_owned());
    }
}

/// An `override` of an `infix` function is `infix` too, though the override
/// does not write the word: the Kotlin LSP shows it.
fn inherit_infix(snapshot: &Snapshot, found: &Found<'_>, modifiers: &mut Modifiers) {
    let has = |modifiers: &Modifiers, word: &str| modifiers.words.iter().any(|w| w == word);
    if !has(modifiers, "override") || has(modifiers, "infix") {
        return;
    }
    let Some(owner) = snapshot.enclosing(found.file, found.node.start) else {
        return;
    };
    let family = snapshot.with_supertypes(&owner);
    for above in family.iter().skip(1) {
        let mut same = Vec::new();
        snapshot.members_of_named(above, &found.name.text, &mut same);
        for member in same {
            if member.file.language != Language::Kotlin {
                continue;
            }
            let Some(raw) = raw_tree(&member.file.text) else {
                continue;
            };
            let Some(declaration) = declaration_at(&raw, member.name.start) else {
                continue;
            };
            if declaration.node.kind == "function_declaration"
                && has(
                    &modifiers_with(declaration.node, &[], member.file.library),
                    "infix",
                )
            {
                modifiers.words.push("infix".to_owned());
                return;
            }
        }
    }
}

/// A library is read through its class files, which do not say whether a
/// member overrides one: the Kotlin LSP writes no `override` there.
fn forget_override_of_library(modifiers: &mut Modifiers, library: bool) {
    if library {
        modifiers.words.retain(|word| word != "override");
    }
}

/// The visibility, modality and the other modifiers, in the order the Kotlin
/// LSP writes them. `public` and `final` are what an absent word means, and
/// `actual` is the platform's business.
fn modifier_text(words: &[String], drop: &[&str]) -> String {
    let has = |word: &str| words.iter().any(|written| written == word);
    let mut ordered: Vec<&str> = Vec::new();
    for visibility in ["private", "protected", "internal"] {
        if has(visibility) {
            ordered.push(visibility);
        }
    }
    for modality in ["abstract", "open", "sealed"] {
        if has(modality) {
            ordered.push(modality);
        }
    }
    if has("override") {
        ordered.push("override");
    }
    for word in words {
        let word = word.as_str();
        let placed = matches!(
            word,
            "private"
                | "protected"
                | "internal"
                | "public"
                | "abstract"
                | "open"
                | "sealed"
                | "final"
                | "override"
                | "actual"
        );
        if !placed && !drop.contains(&word) {
            ordered.push(word);
        }
    }
    ordered.join(" ")
}

fn with_lines(annotations: &[String], rest: String) -> String {
    let mut text = String::new();
    for annotation in annotations {
        text.push_str(annotation);
        text.push('\n');
    }
    text.push_str(&rest);
    text
}

fn words_then(words: String, rest: String) -> String {
    if words.is_empty() {
        rest
    } else {
        format!("{words} {rest}")
    }
}

/// A type as written, in the Kotlin LSP's spacing and with the packages it
/// names it by dropped.
pub(super) fn type_text(node: &Syn) -> String {
    normalized(&node.text)
}

fn normalized(written: &str) -> String {
    let mut collapsed = String::new();
    let mut pending_space = false;
    for character in written.chars() {
        if character.is_whitespace() {
            pending_space = true;
            continue;
        }
        if pending_space && !collapsed.is_empty() {
            collapsed.push(' ');
        }
        pending_space = false;
        collapsed.push(character);
    }
    let mut spaced = String::new();
    let characters: Vec<char> = collapsed.chars().collect();
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character == '-' && characters.get(index + 1) == Some(&'>') {
            while spaced.ends_with(' ') {
                spaced.pop();
            }
            spaced.push_str(" -> ");
            index += 2;
            while characters.get(index) == Some(&' ') {
                index += 1;
            }
            continue;
        }
        if character == ',' {
            spaced.push_str(", ");
            index += 1;
            while characters.get(index) == Some(&' ') {
                index += 1;
            }
            continue;
        }
        spaced.push(character);
        index += 1;
    }
    without_packages(&spaced)
}

/// `kotlin.collections.List<java.io.File>` as `List<File>`: a dotted run of
/// lower-case words in front of a name is a package.
fn without_packages(text: &str) -> String {
    let characters: Vec<char> = text.chars().collect();
    let mut result = String::new();
    let mut index = 0;
    // The word before was a package of this dotted run (`java` of
    // `java.math.BigDecimal`), so the next one may be one too.
    let mut after_package = false;
    while index < characters.len() {
        let character = characters[index];
        if character.is_alphabetic() || character == '_' {
            let start = index;
            while index < characters.len()
                && (characters[index].is_alphanumeric() || characters[index] == '_')
            {
                index += 1;
            }
            let word: String = characters[start..index].iter().collect();
            let package = word.chars().next().is_some_and(char::is_lowercase)
                && characters.get(index) == Some(&'.')
                && characters
                    .get(index + 1)
                    .is_some_and(|next| next.is_alphabetic())
                && (after_package
                    || start
                        .checked_sub(1)
                        .is_none_or(|before| characters[before] != '.'));
            if package {
                // Skip the word and its dot, if a type follows somewhere in
                // the dotted run.
                let rest: String = characters[index + 1..].iter().collect();
                let run: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
                    .collect();
                if run
                    .split('.')
                    .any(|part| part.chars().next().is_some_and(char::is_uppercase))
                {
                    index += 1;
                    after_package = true;
                    continue;
                }
            }
            after_package = false;
            result.push_str(&word);
            continue;
        }
        after_package = false;
        result.push(character);
        index += 1;
    }
    result
}

/// `Builder<T>` as the Kotlin LSP writes it where `Builder` is nested:
/// `Assertion.Builder<T>`, with the types it is nested in, however the
/// source imports it.
fn with_outer_types(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    text: &str,
) -> String {
    // The type parameters in scope name no type.
    let mut introduced: Vec<&str> = Vec::new();
    for node in declaration.parents.iter().copied().chain([declaration.node]) {
        if let Some(parameters) = node.first("type_parameters") {
            introduced.extend(
                parameters
                    .all("type_parameter")
                    .filter_map(|parameter| parameter.first("identifier"))
                    .map(|name| name.text.as_str()),
            );
        }
    }
    let characters: Vec<char> = text.chars().collect();
    let mut result = String::new();
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if !(character.is_alphabetic() || character == '_') {
            result.push(character);
            index += 1;
            continue;
        }
        let start = index;
        while index < characters.len()
            && (characters[index].is_alphanumeric() || characters[index] == '_')
        {
            index += 1;
        }
        let word: String = characters[start..index].iter().collect();
        let first_of_run = start
            .checked_sub(1)
            .is_none_or(|before| characters[before] != '.');
        if first_of_run
            && word.starts_with(char::is_uppercase)
            && !introduced.contains(&word.as_str())
            && let Some(type_found) = snapshot.type_named(&word, found.file)
        {
            let qualified = snapshot.qualified_type_name(type_found.file, type_found.node);
            let own_package = snapshot.package(type_found.file).unwrap_or_default();
            let inside = qualified
                .strip_prefix(&format!("{own_package}."))
                .unwrap_or(&qualified);
            if inside.contains('.') && inside.ends_with(&format!(".{word}")) {
                result.push_str(inside);
                continue;
            }
        }
        result.push_str(&word);
        // A type argument the file imports and nothing declares is an error
        // type to the Kotlin LSP, which writes it without its `?`.
        let argument = result[..result.len() - word.len()]
            .trim_end()
            .ends_with(['<', ',']);
        if argument
            && characters.get(index) == Some(&'?')
            && imports(found.file).into_iter().any(|import| {
                !import.wildcard && !import.is_static && import.visible_name() == word
            })
            && snapshot.type_named(&word, found.file).is_none()
        {
            index += 1;
        }
    }
    result
}

fn type_parameters(node: &Syn, any_is_kotlin: bool) -> String {
    let Some(parameters) = node.first("type_parameters") else {
        return String::new();
    };
    let listed: Vec<String> = parameters
        .all("type_parameter")
        .map(|parameter| type_parameter(parameter, any_is_kotlin))
        .collect();
    if listed.is_empty() {
        String::new()
    } else {
        format!("<{}>", listed.join(", "))
    }
}

fn type_parameter(node: &Syn, any_is_kotlin: bool) -> String {
    let mut variance = String::new();
    if let Some(modifiers) = node.first("type_parameter_modifiers") {
        let mut words = Vec::new();
        leaf_words(modifiers, &mut words);
        variance = words.join(" ");
    }
    let name = node
        .first("identifier")
        .map(|name| name.text.clone())
        .unwrap_or_default();
    let bound = node
        .children
        .iter()
        .find(|child| is_type_node(child))
        .filter(|bound| !is_default_bound(bound, any_is_kotlin))
        .map(type_text);
    let head = words_then(variance, name);
    match bound {
        Some(bound) => format!("{head} : {bound}"),
        None => head,
    }
}

pub(super) fn is_type_node(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "user_type"
            | "nullable_type"
            | "function_type"
            | "parenthesized_type"
            | "non_nullable_type"
            | "dynamic"
    )
}

/// Whether `Any` names `kotlin.Any`: no project type has that name.
fn kotlin_any(snapshot: &Snapshot, found: &Found<'_>) -> bool {
    snapshot.type_named("Any", found.file).is_none()
}

/// Kotlin spec, Type system, Type parameters: a type parameter without a
/// bound is `F <: kotlin.Any?`, the same as `F : Any?`. So that bound can be
/// left out. A project class named `Any` is not `kotlin.Any`, so its `Any?`
/// stays.
fn is_default_bound(bound: &Syn, any_is_kotlin: bool) -> bool {
    match type_text(bound).as_str() {
        "kotlin.Any?" => true,
        "Any?" => any_is_kotlin,
        _ => false,
    }
}

/// The `where T : A` clauses are folded into the bounds only where the
/// parameter has none; the Kotlin LSP writes them after the signature.
fn where_clause(node: &Syn, any_is_kotlin: bool) -> String {
    let Some(constraints) = node.first("type_constraints") else {
        return String::new();
    };
    let listed: Vec<String> = constraints
        .all("type_constraint")
        .filter_map(|constraint| {
            let name = constraint.first("identifier")?;
            let bound = constraint
                .children
                .iter()
                .find(|child| is_type_node(child))?;
            if is_default_bound(bound, any_is_kotlin) {
                return None;
            }
            Some(format!("{} : {}", name.text, type_text(bound)))
        })
        .collect();
    if listed.is_empty() {
        String::new()
    } else {
        format!(" where {}", listed.join(", "))
    }
}

fn function(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    library: bool,
) -> String {
    let node = declaration.node;
    let mut modifiers = modifiers_with(node, &declaration.leading_annotations(), library);
    open_by_override(&mut modifiers, declaration);
    forget_override_of_library(&mut modifiers, library);
    inherit_infix(snapshot, found, &mut modifiers);
    let words = modifier_text(&modifiers.words, &[]);
    let nested = |text: String| with_outer_types(snapshot, found, declaration, &text);
    let inherited = if modifiers.words.iter().any(|word| word == "override") {
        inherited_defaults(snapshot, found, node)
    } else if modifiers.words.iter().any(|word| word == "actual") && found.file.library {
        expect_defaults(snapshot, found)
    } else {
        Vec::new()
    };
    let parameters = nested(
        node.first("function_value_parameters")
            .map(|list| parameter_list_inheriting(list, false, &inherited))
            .unwrap_or_default(),
    );
    // The receiver is the type written before the name.
    let name = node.child("name");
    let receiver = node
        .children
        .iter()
        .take_while(|child| Some(*child as *const Syn) != name.map(|name| name as *const Syn))
        .find(|child| is_type_node(child))
        .map(|receiver| nested(type_text(receiver)));
    let name_text = name.map(|name| name.text.clone()).unwrap_or_default();
    let after_parameters = node
        .children
        .iter()
        .skip_while(|child| child.kind != "function_value_parameters");
    let returned = after_parameters
        .skip(1)
        .find(|child| is_type_node(child))
        .map(|returned| nested(type_text(returned)));
    let returned = match returned {
        Some(written) => Some(written),
        None => {
            let expression_body = node
                .first("function_body")
                .is_some_and(|body| body.first("=").is_some());
            if expression_body {
                // `= value as Type` is the type written after the `as`, as
                // it is written; a safe cast (`as?`) is nullable, left out.
                let cast = body_cast_type(node).map(|written| nested(type_text(written)));
                // A call nothing resolves has the callee's name for its
                // type, as the Kotlin LSP writes an error type.
                cast.or_else(|| snapshot.type_of_declaration(found).map(|inferred| nested(inferred.written())))
                    .or_else(|| {
                        let call = node
                            .first("function_body")?
                            .children
                            .iter()
                            .find(|child| child.kind == "call_expression")?;
                        let callee = call.children.first()?;
                        (callee.kind == "identifier").then(|| callee.text.clone())
                    })
            } else {
                None
            }
        }
    };
    let returns = returned
        .filter(|written| written != "Unit")
        .map(|written| format!(": {written}"))
        .unwrap_or_default();
    let introduced = type_parameters(node, kotlin_any(snapshot, found));
    let generic = if introduced.is_empty() {
        String::new()
    } else {
        format!("{introduced} ")
    };
    let owner = receiver
        .map(|receiver| format!("{receiver}."))
        .unwrap_or_default();
    let rest = format!(
        "fun {generic}{owner}{name_text}({parameters}){returns}{}",
        where_clause(node, kotlin_any(snapshot, found))
    );
    with_lines(&modifiers.annotations, words_then(words, rest))
}

/// The defaults of the function an `override` overrides: the first function
/// of that name in the supertypes with as many parameters and a default (an
/// override in between that has none passes the original's through).
fn inherited_defaults(snapshot: &Snapshot, found: &Found<'_>, own: &Syn) -> Vec<bool> {
    let counted = |node: &Syn| node.first("function_value_parameters").map(defaults_of);
    let own = counted(own).map_or(0, |list| list.len());
    let Some(owner) = snapshot.enclosing(found.file, found.node.start) else {
        return Vec::new();
    };
    for above in snapshot.with_supertypes(&owner).iter().skip(1) {
        let mut same = Vec::new();
        snapshot.members_of_named(above, &found.name.text, &mut same);
        for member in same {
            let Some(raw) = raw_tree(&member.file.text) else {
                continue;
            };
            let Some(declaration) = declaration_at(&raw, member.name.start) else {
                continue;
            };
            if declaration.node.kind != "function_declaration" {
                continue;
            }
            let same_count = |list: &Vec<bool>| list.len() == own && list.contains(&true);
            if let Some(defaults) = counted(declaration.node).filter(same_count) {
                return defaults;
            }
        }
    }
    Vec::new()
}

/// The defaults of the `expect` function an `actual` matches. An `actual`
/// may not declare defaults; they belong to the `expect` (the compiler rule
/// ACTUAL_FUNCTION_WITH_DEFAULT_ARGUMENTS, see `spec/expect-actual-defaults.md`).
fn expect_defaults(snapshot: &Snapshot, found: &Found<'_>) -> Vec<bool> {
    kdoc::expect_declaration(snapshot, found)
        .map(|(_, raw, _)| raw.first("function_value_parameters").map(defaults_of).unwrap_or_default())
        .unwrap_or_default()
}

/// The type of `= value as Type` in a function's body.
fn body_cast_type(function: &Syn) -> Option<&Syn> {
    let cast = function.first("function_body")?.first("as_expression")?;
    let mut rest = cast.children.iter().skip_while(|child| child.kind != "as");
    rest.next()?;
    rest.find(|child| is_type_node(child))
}

/// `a: A, vararg b: B = ...` of a `function_value_parameters`.
/// The same, the names of a function type's parameters
/// (`(index: Int, Byte) -> R`) left out where `anonymous`.
pub(super) fn parameter_list_with(parameters: &Syn, anonymous: bool) -> String {
    parameter_list_inheriting(parameters, anonymous, &[])
}

/// Whether each parameter of a `function_value_parameters` has a default.
fn defaults_of(parameters: &Syn) -> Vec<bool> {
    let children = &parameters.children;
    (0..children.len())
        .filter(|&index| children[index].kind == "parameter")
        .map(|index| children.get(index + 1).is_some_and(|next| next.kind == "="))
        .collect()
}

/// [`parameter_list_with`], the parameter at a position of `inherited` that
/// is true marked as having a default (what an `override` takes from the
/// function it overrides).
fn parameter_list_inheriting(parameters: &Syn, anonymous: bool, inherited: &[bool]) -> String {
    let mut listed = Vec::new();
    let mut position = 0;
    let mut pending: Vec<String> = Vec::new();
    let children = &parameters.children;
    for (index, child) in children.iter().enumerate() {
        match child.kind.as_str() {
            "parameter_modifiers" => {
                leaf_words(child, &mut pending);
            }
            "parameter" => {
                let mut text = parameter(child, &pending);
                if anonymous {
                    text = anonymous_function_types(&text);
                    // What a call site does not see of the parameter.
                    for word in ["crossinline ", "noinline "] {
                        text = text.replacen(word, "", 1);
                    }
                }
                pending.clear();
                let written = children.get(index + 1).is_some_and(|next| next.kind == "=");
                if written || inherited.get(position).copied().unwrap_or(false) {
                    text.push_str(" = ...");
                }
                position += 1;
                listed.push(text);
            }
            _ => {}
        }
    }
    listed.join(", ")
}

fn parameter(node: &Syn, modifiers: &[String]) -> String {
    let mut words: Vec<String> = modifiers.to_vec();
    if let Some(inside) = node.first("parameter_modifiers") {
        leaf_words(inside, &mut words);
    }
    let name = node
        .first("identifier")
        .map(|name| name.text.clone())
        .unwrap_or_default();
    let written = node
        .children
        .iter()
        .find(|child| is_type_node(child))
        .map(type_text)
        .unwrap_or_default();
    let head = words_then(words.join(" "), name);
    format!("{head}: {written}")
}

/// `val description: String? = ...` of a primary constructor. A library is
/// read through its class files, which keep the constructor's parameters and
/// not the properties they declare: the Kotlin LSP writes `description:
/// String?` there, without the `val` and the modifiers of the property.
/// `bare` says so; an annotation class is the exception, its parameters are
/// its members in the class file and keep their `val`.
fn class_parameter(node: &Syn, bare: bool) -> String {
    let mut words = Vec::new();
    if let Some(modifiers) = node.first("modifiers")
        && !bare
    {
        let mut annotations = Vec::new();
        collect_modifiers(modifiers, false, &mut annotations, &mut words);
    }
    let binding = node
        .first("val")
        .map(|_| "val")
        .or_else(|| node.first("var").map(|_| "var"))
        .filter(|_| !bare);
    let name = node
        .first("identifier")
        .map(|name| name.text.clone())
        .unwrap_or_default();
    let written = node
        .children
        .iter()
        .find(|child| is_type_node(child))
        .map(type_text)
        .unwrap_or_default();
    let mut head = modifier_text(&words, &[]);
    if let Some(binding) = binding {
        head = words_then(head, binding.to_owned());
    }
    let mut text = format!("{} : {written}", words_then(head, name));
    // `name : T` is written `name: T`.
    text = text.replacen(" : ", ": ", 1);
    if node.first("=").is_some() {
        text.push_str(" = ...");
    }
    text
}

/// The annotations are written above it; modifiers are left out.
fn type_alias(declaration: &Declaration<'_>, library: bool) -> String {
    let node = declaration.node;
    let modifiers = modifiers_with(node, &declaration.leading_annotations(), library);
    let name = name_of(node)
        .map(|name| name.text.clone())
        .unwrap_or_default();
    let target = node
        .children
        .iter()
        .rev()
        .find(|child| is_type_node(child))
        .map(type_text)
        .unwrap_or_default();
    with_lines(&modifiers.annotations, format!("typealias {name} = {target}"))
}

fn property(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    library: bool,
) -> String {
    let node = declaration.node;
    let mut modifiers = modifiers_with(node, &declaration.leading_annotations(), library);
    open_by_override(&mut modifiers, declaration);
    forget_override_of_library(&mut modifiers, library);
    // `inline val` makes its accessors inline: the Kotlin LSP writes it there.
    let inline = modifiers.words.iter().any(|word| word == "inline");
    let words = modifier_text(&modifiers.words, &["inline"]);
    let binding = if node.first("var").is_some() {
        "var"
    } else {
        "val"
    };
    let declared = node.first("variable_declaration");
    let name = declared
        .and_then(|declared| declared.first("identifier"))
        .map(|name| name.text.clone())
        .unwrap_or_default();
    let nested = |text: String| with_outer_types(snapshot, found, declaration, &text);
    let written = declared
        .and_then(|declared| declared.children.iter().find(|child| is_type_node(child)))
        .map(|written| nested(type_text(written)))
        .or_else(|| {
            let whole = whole_property(found);
            snapshot
                .type_of_declaration(whole.as_ref().unwrap_or(found))
                .map(|inferred| inferred.written())
        });
    let receiver = node
        .children
        .iter()
        .take_while(|child| child.kind != "variable_declaration")
        .find(|child| is_type_node(child))
        .map(|receiver| nested(type_text(receiver)));
    let introduced = type_parameters(node, kotlin_any(snapshot, found));
    let generic = if introduced.is_empty() {
        String::new()
    } else {
        format!("{introduced} ")
    };
    let owner = receiver
        .map(|receiver| format!("{receiver}."))
        .unwrap_or_default();
    let typed = written
        .map(|written| format!(": {written}"))
        .unwrap_or_default();
    let mut text = format!("{binding} {generic}{owner}{name}{typed}");
    // The Kotlin LSP writes the value of a `const val`, not of other
    // properties.
    if modifiers.words.iter().any(|word| word == "const")
        && let Some(value) = constant_value(node)
    {
        text.push_str(&format!(" = {value}"));
    }
    // An accessor with annotations or modifiers is written under the
    // property: `inline get()`.
    for accessor in node
        .children
        .iter()
        .filter(|child| matches!(child.kind.as_str(), "getter" | "setter"))
    {
        let own = modifiers_of(accessor, library);
        let mut accessor_words = modifier_text(&own.words, &[]);
        if accessor.kind == "getter" && inline && accessor_words.is_empty() {
            accessor_words = "inline".to_owned();
        } else if inline && accessor.kind == "getter" {
            accessor_words = format!("inline {accessor_words}");
        }
        // The getter of an open property is open: the Kotlin LSP lists it.
        let open_getter =
            accessor.kind == "getter" && modifiers.words.iter().any(|word| word == "open");
        // A library's class files tell a property with an accessor of its
        // own from one with the default: the Kotlin LSP lists the first.
        let has_body = accessor
            .children
            .iter()
            .any(|child| child.kind == "function_body");
        let written_in_library = library && has_body;
        // The getter an `override` property writes itself is listed too.
        let written_override = has_body
            && accessor.kind == "getter"
            && modifiers.words.iter().any(|word| word == "override");
        // The getter an interface property writes itself is listed too.
        let written_in_interface = has_body
            && accessor.kind == "getter"
            && declaration
                .parents
                .iter()
                .rev()
                .find(|parent| parent.kind == "class_declaration")
                .is_some_and(|owner| owner.first("interface").is_some());
        if own.annotations.is_empty()
            && accessor_words.is_empty()
            && !open_getter
            && !written_in_library
            && !written_override
            && !written_in_interface
        {
            continue;
        }
        for annotation in &own.annotations {
            text.push_str(&format!("\n    {annotation}"));
        }
        let keyword = if accessor.kind == "getter" {
            "get()"
        } else {
            "set(value)"
        };
        text.push_str(&format!(
            "\n    {}",
            words_then(accessor_words, keyword.to_owned())
        ));
    }
    // A property that `by` hands to a delegate has a getter of its own: the
    // Kotlin LSP lists it.
    if !node.children.iter().any(|child| child.kind == "getter")
        && node.first("property_delegate").is_some()
    {
        text.push_str("\n    get()");
    }
    if inline && !node.children.iter().any(|child| child.kind == "getter") {
        text.push_str("\n    inline get()");
    }
    with_lines(&modifiers.annotations, words_then(words, text))
}

/// A property found on its own name is its declarator, which holds no
/// type. The type is read from the whole declaration around it.
fn whole_property<'a>(found: &Found<'a>) -> Option<Found<'a>> {
    if found.node.kind != "variable_declarator" {
        return None;
    }
    let path = path_to(&found.file.tree, found.node.start);
    let at = path
        .iter()
        .position(|node| std::ptr::eq(*node, found.node))?;
    Some(Found {
        file: found.file,
        node: path.get(at.checked_sub(1)?)?,
        name: found.name,
        bindings: Bindings::new(),
    })
}

/// The value of a constant as the Kotlin LSP writes it. Only a plain
/// decimal number is read, since its source text is its value. Any other
/// initializer gives no value: no case shows yet how the Kotlin LSP writes
/// it.
fn constant_value(property: &Syn) -> Option<&str> {
    let after = property.children.iter().position(|child| child.kind == "=")?;
    let value = property.children.get(after + 1)?;
    let plain = value.kind == "number_literal"
        && value.text.bytes().all(|byte| byte.is_ascii_digit());
    plain.then_some(value.text.as_str())
}

fn class(
    snapshot: &Snapshot,
    found: &Found<'_>,
    declaration: &Declaration<'_>,
    library: bool,
) -> String {
    let node = declaration.node;
    let mut modifiers = modifiers_with(node, &declaration.leading_annotations(), library);
    if library && let Some(written) = bodiless_annotations(&found.file.text, found.name.start.line) {
        modifiers.annotations.splice(0..0, written);
        modifiers.words.push("annotation".to_owned());
    }
    let keyword = if node.kind == "object_declaration" {
        "object"
    } else if node.kind == "companion_object" {
        "companion object"
    } else if node.first("interface").is_some() {
        "interface"
    } else {
        "class"
    };
    let kind_words: Vec<&str> = ["fun", "data", "enum", "annotation", "inner", "value"]
        .into_iter()
        .filter(|word| modifiers.words.iter().any(|written| written == word))
        .collect();
    let words = modifier_text(
        &modifiers.words,
        &[
            "fun",
            "data",
            "enum",
            "annotation",
            "inner",
            "value",
            "companion",
        ],
    );
    // `data` and the like follow the visibility and modality, in the order
    // the source has them.
    let ordered_kind: Vec<&str> = modifiers
        .words
        .iter()
        .map(String::as_str)
        .filter(|word| kind_words.contains(word))
        .collect();
    let name = name_of(node)
        .map(|name| name.text.clone())
        .unwrap_or_default();
    let mut head = words;
    for word in ordered_kind {
        head = words_then(head, word.to_owned());
    }
    head = words_then(head, keyword.to_owned());
    let mut text = words_then(head, name);
    text.push_str(&type_parameters(node, kotlin_any(snapshot, found)));
    if let Some(constructor) = node.first("primary_constructor") {
        let bare = library && !modifiers.words.iter().any(|word| word == "annotation");
        let own = modifiers_of(constructor, library);
        let visibility = modifier_text(&own.words, &[]);
        let parameters: Vec<String> = constructor
            .first("class_parameters")
            .map(|parameters| {
                parameters
                    .all("class_parameter")
                    .map(|parameter| class_parameter(parameter, bare))
                    .collect()
            })
            .unwrap_or_default();
        // `@PublishedApi internal constructor(…)`: the annotations of the
        // constructor are written in front of its keyword.
        if !visibility.is_empty() || !own.annotations.is_empty() {
            let written = own.annotations.iter().cloned().chain(
                (!visibility.is_empty()).then_some(visibility),
            );
            text.push_str(&format!(" {} constructor", written.collect::<Vec<_>>().join(" ")));
        }
        if !parameters.is_empty() {
            text.push_str(&format!("({})", parameters.join(", ")));
        }
    }
    if let Some(specifiers) = node.first("delegation_specifiers") {
        let listed: Vec<String> = specifiers
            .all("delegation_specifier")
            .filter_map(|specifier| supertype(snapshot, found, specifier))
            .collect();
        if !listed.is_empty() {
            text.push_str(&format!(" : {}", listed.join(", ")));
        }
    }
    with_lines(&modifiers.annotations, text)
}

/// `Status()` for a class, `Comparable<T>` for an interface.
fn supertype(snapshot: &Snapshot, found: &Found<'_>, specifier: &Syn) -> Option<String> {
    let user_type = specifier
        .walk()
        .into_iter()
        .find(|node| node.kind == "user_type")?;
    // `@RemoveInVersion("0.19.0") Castable` is written
    // `@RemoveInVersion Castable`: an annotation without its arguments.
    let (annotations, written) = match user_type.first("type_modifiers") {
        Some(modifiers) => {
            let named: Vec<String> = modifiers
                .all("annotation")
                .filter_map(|annotation| {
                    let user_type = annotation
                        .walk()
                        .into_iter()
                        .find(|node| node.kind == "user_type")?;
                    Some(format!("@{}", type_text(user_type)))
                })
                .collect();
            let rest = user_type.text.get(modifiers.text.len()..)?;
            (format!("{} ", named.join(" ")), normalized(rest))
        }
        None => (String::new(), type_text(user_type)),
    };
    // A constructor called in an annotation is not the supertype's.
    let called = specifier
        .children
        .iter()
        .any(|node| node.kind == "constructor_invocation");
    if called {
        return Some(format!("{annotations}{written}()"));
    }
    // A class is written with its constructor call; an interface without.
    let name = written.split('<').next().unwrap_or(&written);
    let declared = snapshot.type_named(name, found.file);
    let is_class = declared
        .as_ref()
        .is_some_and(|declared| declared.node.kind != "interface_declaration");
    // A nested type is written with its outer types, even when the file
    // imports it by its own name.
    let written = match declared.as_ref().map(super::java_hover::outer_names) {
        Some(outers) if !outers.is_empty() && !name.contains('.') => {
            format!("{}.{written}", outers.join("."))
        }
        _ => written,
    };
    Some(
        if is_class && specifier.first("explicit_delegation").is_none() {
            format!("{annotations}{written}()")
        } else {
            format!("{annotations}{written}")
        },
    )
}

/// One declaration of a file parsed on its own, with the comment and the
/// annotations written above it: reading a whole library file again for
/// each of its declarations would take far longer than the declaration.
pub(super) struct Snippet {
    tree: Syn,
    /// The line of the file the snippet begins at.
    first_line: u32,
}

impl Snippet {
    /// The lines of `file` from the comment above `node` to its end.
    pub fn of(lines: &[&str], node: &Syn) -> Option<Self> {
        let mut first = node.start.line as usize;
        // Going up through a block comment: its blank lines (a KDoc with a
        // gap before `@param`) belong to it until the line that opens it.
        let mut in_comment = false;
        while first > 0 {
            let above = lines.get(first - 1)?.trim();
            if in_comment {
                in_comment = !above.starts_with("/*");
                first -= 1;
                continue;
            }
            in_comment = above.ends_with("*/") && !above.starts_with("/*");
            let part_of_it = above.starts_with('@')
                || above.starts_with('*')
                || above.starts_with("/*")
                || above.starts_with("//")
                || above.ends_with("*/");
            if !part_of_it {
                break;
            }
            first -= 1;
        }
        let last = (node.end.line as usize).min(lines.len().checked_sub(1)?);
        let text = lines.get(first..=last)?.join("\n");
        Some(Self {
            tree: raw_tree(&text)?,
            first_line: first as u32,
        })
    }

    /// The declaration named by the identifier at `name` of the file.
    pub fn declaration(&self, name: crate::parser::Position) -> Option<Declaration<'_>> {
        let at = crate::parser::Position {
            line: name.line.checked_sub(self.first_line)?,
            column: name.column,
        };
        let mut declaration = declaration_at(&self.tree, at)?;
        declaration.line_shift = self.first_line;
        Some(declaration)
    }
}

/// `name: (index: Int, Byte) -> R` as `name: (Int, Byte) -> R`: the Kotlin
/// LSP does not list the names a function type gives its parameters.
pub(super) fn anonymous_function_types(parameter: &str) -> String {
    // Everything after the parameter's own `name: `.
    let Some((name, written)) = parameter.split_once(": ") else {
        return parameter.to_owned();
    };
    let characters: Vec<char> = written.chars().collect();
    let mut result = String::new();
    let mut index = 0;
    while index < characters.len() {
        let character = characters[index];
        if character.is_alphabetic() || character == '_' {
            let start = index;
            while index < characters.len()
                && (characters[index].is_alphanumeric() || characters[index] == '_')
            {
                index += 1;
            }
            let follows =
                characters.get(index) == Some(&':') && characters.get(index + 1) == Some(&' ');
            if follows {
                index += 2;
                continue;
            }
            result.extend(&characters[start..index]);
            continue;
        }
        result.push(character);
        index += 1;
    }
    format!("{name}: {result}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parameters(library: bool) -> Vec<String> {
        let tree = raw_tree("data class Left<out A>(val value: A, private var n: Int = 1)\n").unwrap();
        tree.walk()
            .into_iter()
            .filter(|node| node.kind == "class_parameter")
            .map(|node| class_parameter(node, library))
            .collect()
    }

    fn cast_of(source: &str) -> Option<String> {
        let tree = raw_tree(source).unwrap();
        let function = tree.walk().into_iter().find(|node| node.kind == "function_declaration")?;
        body_cast_type(function).map(type_text)
    }

    #[test]
    fn a_function_written_as_a_cast_returns_the_type_written_after_the_as() {
        let source = "fun <L, R> B<E<L, R>>.isRight() =\n  assert { } as A.B<E.Right<R>>\n";
        assert_eq!(cast_of(source).as_deref(), Some("A.B<E.Right<R>>"));
        assert_eq!(cast_of("fun f() = g() as? Int\n"), None);
        assert_eq!(cast_of("fun f() = g()\n"), None);
    }

    #[test]
    fn a_constructor_property_of_a_library_is_written_as_a_parameter() {
        assert_eq!(parameters(true), vec!["value: A", "n: Int = ..."]);
    }

    #[test]
    fn a_constructor_property_of_a_project_keeps_its_binding() {
        assert_eq!(
            parameters(false),
            vec!["val value: A", "private var n: Int = ..."]
        );
    }

    fn type_parameters_of(source: &str) -> String {
        let tree = raw_tree(source).unwrap();
        let function = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "function_declaration")
            .unwrap();
        type_parameters(function, true)
    }

    #[test]
    fn a_type_parameter_with_the_default_bound_is_written_without_it() {
        // Kotlin spec, Type system, Type parameters: `F` is `F <: kotlin.Any?`.
        assert_eq!(type_parameters_of("fun <T : Any?> expectCatching() {}\n"), "<T>");
        assert_eq!(type_parameters_of("fun <T> expectCatching() {}\n"), "<T>");
    }

    #[test]
    fn a_project_class_named_any_keeps_the_written_bound() {
        // A project `Any` is not kotlin.Any, so `Any?` is not the default there.
        let tree = raw_tree("fun <T : Any?> f() {}\n").unwrap();
        let function = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "function_declaration")
            .unwrap();
        assert_eq!(type_parameters(function, false), "<T : Any?>");
    }

    #[test]
    fn a_where_clause_with_the_default_bound_is_left_out() {
        let where_of = |source: &str| {
            let tree = raw_tree(source).unwrap();
            let function = tree
                .walk()
                .into_iter()
                .find(|node| node.kind == "function_declaration")
                .unwrap();
            where_clause(function, true)
        };
        assert_eq!(where_of("fun <T> f() where T : Any?\n"), "");
        assert_eq!(where_of("fun <T> f() where T : Any?, T : Foo\n"), " where T : Foo");
        assert_eq!(where_of("fun <T> f() where T : Foo\n"), " where T : Foo");
    }

    #[test]
    fn a_type_parameter_with_another_bound_keeps_it() {
        // Kotlin spec, Declarations: `T : U` is a restriction. Only `Any?` is the default.
        assert_eq!(type_parameters_of("fun <T : Any> f() {}\n"), "<T : Any>");
        assert_eq!(
            type_parameters_of("fun <T : Comparable<T>> f() {}\n"),
            "<T : Comparable<T>>"
        );
        assert_eq!(type_parameters_of("fun <T : Foo?> f() {}\n"), "<T : Foo?>");
    }

    #[test]
    fn a_library_member_is_written_without_override() {
        let mut modifiers = Modifiers {
            annotations: Vec::new(),
            words: vec!["override".to_owned(), "inline".to_owned()],
        };
        forget_override_of_library(&mut modifiers, false);
        assert_eq!(modifiers.words.len(), 2);
        forget_override_of_library(&mut modifiers, true);
        assert_eq!(modifiers.words, vec!["inline"]);
    }
    #[test]
    fn a_fully_qualified_type_loses_every_package_word() {
        assert_eq!(
            without_packages("(T) -> java.math.BigDecimal"),
            "(T) -> BigDecimal"
        );
        assert_eq!(without_packages("Map<java.util.regex.Pattern, kotlin.Int>"), "Map<Pattern, Int>");
    }

    #[test]
    fn a_comment_with_a_blank_line_inside_belongs_to_its_declaration() {
        let text = "/**\n * Returns it.\n\n * @param other the other.\n */\npublic fun CharSequence.common(other: CharSequence): String {\n    return \"\"\n}";
        let lines: Vec<&str> = text.lines().collect();
        let tree = raw_tree(text).unwrap();
        let function = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "function_declaration")
            .unwrap();
        let snippet = Snippet::of(&lines, function).unwrap();
        assert_eq!(snippet.first_line, 0);
        assert!(snippet.declaration(function.child("name").unwrap().start).is_some());
    }
}
