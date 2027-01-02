//! What the trees say of declarations, written types, imports, members and parameters, without a snapshot.

use super::*;

/// Whether a declaration is a Kotlin `expect` one, whose body is its
/// platform's `actual` declaration.
/// Whether `member` is a private field of a Java class that the Kotlin file
/// `from` reads by name: it is not the field, but the getter, that it means.
pub(super) fn is_private_java_field(member: &Found<'_>, from: &FileView) -> bool {
    interop::reads_getter_as_property(from.language, member.file.language)
        && member.node.kind == "field_declaration"
        && member.node.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "private")
        })
}

/// Whether a declaration is marked `override`.
pub(super) fn is_override(declaration: &Syn) -> bool {
    declaration.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .text
            .split_whitespace()
            .any(|word| word == "override")
    })
}

pub(super) fn is_expected(declaration: &Syn) -> bool {
    declaration
        .children
        .iter()
        .filter(|child| child.kind == "modifiers")
        .any(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "expect")
        })
}

/// The functions declared at the top of a file, outside any type.
/// The Kotlin properties a Java accessor call may mean: `radius` of
/// `getRadius`, `isEmpty` of `isEmpty`, `label` or `isLabel` of
/// `setLabel`.
pub(super) fn kotlin_properties_of_accessor(name: &str) -> Vec<String> {
    let decapitalized = |rest: &str| {
        let mut characters = rest.chars();
        characters
            .next()
            .filter(|first| first.is_uppercase())
            .map(|first| format!("{}{}", first.to_lowercase(), characters.as_str()))
    };
    if let Some(rest) = name.strip_prefix("get") {
        return decapitalized(rest).into_iter().collect();
    }
    if name
        .strip_prefix("is")
        .is_some_and(|rest| rest.starts_with(char::is_uppercase))
    {
        return vec![name.to_owned()];
    }
    if let Some(rest) = name.strip_prefix("set") {
        return decapitalized(rest)
            .into_iter()
            .chain(Some(format!("is{rest}")))
            .collect();
    }
    Vec::new()
}

/// A Kotlin property, lowered: a field of a class body, or a `val`/`var`
/// parameter of a primary constructor.
pub fn is_kotlin_property(node: &Syn) -> bool {
    match node.kind.as_str() {
        "field_declaration" => true,
        "formal_parameter" | "class_parameter" => {
            let written = node.text.trim_start();
            written.starts_with("val ")
                || written.starts_with("var ")
                || node
                    .children
                    .iter()
                    .any(|child| matches!(child.text.as_str(), "val" | "var"))
        }
        _ => false,
    }
}

/// Whether the declaration is a Kotlin property. A declaration found at its
/// name is the declarator (`variable_declarator`) of a class body property;
/// one found from a use is the whole `field_declaration`.
/// The name a Kotlin function carries in `@JvmName("name")`: the one Java
/// calls it by.
pub fn jvm_name_of(node: &Syn) -> Option<String> {
    if !is_callable(node) {
        return None;
    }
    let head = node.text.split("fun ").next()?;
    let named = &head[head.find("@JvmName(\"")? + "@JvmName(\"".len()..];
    Some(named[..named.find('"')?].to_owned())
}

pub fn declares_kotlin_property(declaration: &Found<'_>) -> bool {
    if is_kotlin_property(declaration.node) {
        return true;
    }
    declaration.node.kind == "variable_declarator"
        && path_to(&declaration.file.tree, declaration.name.start)
            .iter()
            .rev()
            .skip_while(|node| !std::ptr::eq(**node, declaration.node))
            .nth(1)
            .is_some_and(|parent| parent.kind == "field_declaration")
}

/// The class Java sees a Kotlin file's top-level declarations in: the
/// name `@file:JvmName` gives it, else the file's name and `Kt`
/// (`Shapes.kt` is `ShapesKt`).
pub fn facade_class_name(file: &FileView) -> Option<String> {
    if !interop::has_facade_class(file.language) {
        return None;
    }
    // File annotations come before the package header.
    let header = file
        .tree
        .first("package_declaration")
        .map_or(file.text.len(), |package| {
            file.text_between(Position { line: 0, column: 0 }, package.start)
                .len()
        });
    if let Some(at) = file.text[..header].find("@file:JvmName(") {
        let named = &file.text[at + "@file:JvmName(".len()..];
        let named = named.split(')').next()?.trim().trim_matches('"');
        if !named.is_empty() {
            return Some(named.to_owned());
        }
    }
    let stem = std::path::Path::new(file.uri.path())
        .file_stem()?
        .to_str()?;
    let mut characters = stem.chars();
    let first = characters.next()?;
    Some(format!("{}{}Kt", first.to_uppercase(), characters.as_str()))
}

pub(super) fn top_level_functions(file: &FileView) -> impl Iterator<Item = &Syn> {
    file.tree
        .children
        .iter()
        .filter(|node| node.kind == "method_declaration")
}

/// The properties declared at the top of a file, outside any type and
/// with no receiver: each declaration with the name of one declarator.
pub(super) fn top_level_properties(file: &FileView) -> impl Iterator<Item = (&Syn, &Syn)> {
    file.tree
        .children
        .iter()
        .filter(|node| node.kind == "field_declaration" && node.child("receiver").is_none())
        .flat_map(|declaration| {
            declaration
                .all("variable_declarator")
                .filter_map(move |declarator| Some((declaration, declarator.child("name")?)))
        })
}

/// Whether a Kotlin property is compiled to a field of its own that Java
/// reads by the property's name: `const val`, `@JvmField`, `lateinit`.
pub(super) fn has_jvm_field(property: &Syn) -> bool {
    property.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .text
            .split_whitespace()
            .any(|word| matches!(word, "const" | "@JvmField" | "lateinit"))
    })
}

/// Whether a type is or has among its arguments one of `parameters`.
pub(super) fn mentions(written: &Type, parameters: &[String]) -> bool {
    parameters.contains(&written.name)
        || written
            .arguments
            .iter()
            .any(|argument| mentions(argument, parameters))
}

/// Binds the `parameters` a written type has to what stands in their place
/// in the type given for it: `List<T>` given `List<String>` binds `T`.
pub(super) fn unify(written: &Type, given: &Type, parameters: &[String], bindings: &mut Bindings) {
    if parameters.contains(&written.name) {
        if given.dimensions >= written.dimensions && !bindings.contains_key(&written.name) {
            let mut bound = without_kotlin_variance(given.clone());
            bound.dimensions -= written.dimensions;
            // `Array<out T>` given `Array<out E>`: `T` is `E`, the
            // projection is matched and not part of what `T` stands for.
            if written.wildcard.is_some() {
                bound.wildcard = None;
            }
            bindings.insert(written.name.clone(), bound);
        }
        return;
    }
    if written.name == given.name {
        for (written, given) in written.arguments.iter().zip(&given.arguments) {
            unify(written, given, parameters, bindings);
        }
    }
}

/// `T` of `Box<T>` bound to `String` of `Box<String>`.
pub(super) fn bound(declaration: &Syn, arguments: &[Type]) -> Bindings {
    let parameters = declaration
        .child("type_parameters")
        .map(|parameters| {
            parameters
                .all("type_parameter")
                .filter_map(|parameter| parameter.first("type_identifier"))
                .map(|name| name.text.clone())
                .collect::<Vec<String>>()
        })
        .unwrap_or_default();
    parameters
        .into_iter()
        .zip(arguments.iter().cloned().map(without_kotlin_variance))
        .collect()
}

/// `argument` bound to a type parameter: Kotlin's `out E` of `Array<out E>`
/// binds `E`, the variance being the type's own.
fn without_kotlin_variance(mut argument: Type) -> Type {
    if argument.wildcard == Some("out ") {
        argument.wildcard = None;
    }
    argument
}

pub fn substituted(written: Type, bindings: &Bindings) -> Type {
    substituted_at(written, bindings, true)
}

/// [`substituted`], where `top` says the type is the whole of what is
/// written and not an argument of another one.
fn substituted_at(written: Type, bindings: &Bindings, top: bool) -> Type {
    if let Some(bound) = bindings.get(&written.name) {
        let mut bound = bound.clone();
        // What a bare `?` stands for is an `Object`, as far as anything
        // asked of it goes; as an argument (`Node<S>` with `S` = `*`) it
        // stays the star projection the Kotlin LSP writes `Node<*>` for.
        if top && bound.name == "?" && bound.wildcard.is_none() {
            bound = Type::named("Object");
        }
        bound.dimensions += written.dimensions;
        bound.wildcard = bound.wildcard.or(written.wildcard);
        bound.nullable |= written.nullable;
        bound.platform |= written.platform;
        return bound;
    }
    Type {
        name: written.name,
        arguments: written
            .arguments
            .into_iter()
            .map(|argument| substituted_at(argument, bindings, false))
            .collect(),
        dimensions: written.dimensions,
        wildcard: written.wildcard,
        qualifier: written.qualifier,
        nullable: written.nullable,
        platform: written.platform,
        also: None,
    }
}

/// The type a type node writes.
pub fn type_of_node(node: &Syn) -> Type {
    let mut written = type_without_mark(node);
    written.nullable = node.children.iter().any(|child| child.kind == "?");
    written
}

fn type_without_mark(node: &Syn) -> Type {
    match node.kind.as_str() {
        "generic_type" => {
            let name = node
                .children
                .first()
                .map(|child| last_segment(&written_name(child)).to_owned())
                .unwrap_or_default();
            let qualifier = node
                .children
                .first()
                .filter(|child| child.kind == "scoped_type_identifier")
                .and_then(|child| qualifier_of(&written_name(child)));
            let arguments = node
                .first("type_arguments")
                .map(|arguments| {
                    arguments
                        .children
                        .iter()
                        .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | ","))
                        .map(type_of_node)
                        .collect()
                })
                .unwrap_or_default();
            Type {
                name,
                arguments,
                qualifier,
                ..Type::default()
            }
        }
        "array_type" => {
            let mut element = node.child("element").map(type_of_node).unwrap_or_default();
            element.dimensions += 1;
            element
        }
        "wildcard" => {
            let bound = node
                .children
                .iter()
                .find(|child| child.kind.ends_with("type") || child.kind.ends_with("identifier"));
            match bound {
                Some(bound) => {
                    let mut written = type_of_node(bound);
                    written.wildcard =
                        Some(if node.children.iter().any(|child| child.kind == "super") {
                            "? super "
                        } else {
                            "? extends "
                        });
                    written
                }
                None => Type::named("?"),
            }
        }
        // JLS 9.7.4: an annotation on a type use is not part of the name of
        // the type. `@NonNull K` is `K`, so the annotations are skipped and
        // the type they annotate is read.
        "annotated_type" => node
            .children
            .iter()
            .find(|child| crate::feature::outline::is_type(child))
            .map_or_else(|| Type::named(node.text.trim()), type_of_node),
        // A function type is named by all of it: `T.() -> R` is not `R`
        // qualified by `T.()`.
        "function_type" => Type::named(node.text.trim()),
        _ => {
            let text = written_name(node);
            let mut written = Type::named(last_segment(&text));
            if node.kind == "scoped_type_identifier" {
                written.qualifier = qualifier_of(&text);
            }
            written
        }
    }
}

/// A type's dotted name as written, without the annotations between its
/// segments (`Connection.@Nullable Response` is `Connection.Response`).
pub(super) fn written_name(node: &Syn) -> String {
    if node.kind != "scoped_type_identifier" {
        return node.text.trim().to_owned();
    }
    node.children
        .iter()
        .filter(|child| {
            matches!(
                child.kind.as_str(),
                "type_identifier" | "scoped_type_identifier"
            )
        })
        .map(written_name)
        .collect::<Vec<_>>()
        .join(".")
}

/// `org.demo` of `org.demo.Shape`: what a dotted name is qualified with.
pub(super) fn qualifier_of(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect();
    name.rsplit_once('.')
        .map(|(qualifier, _)| qualifier.to_owned())
}

pub(super) fn last_segment(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// Every type below `node`, nested ones included, by name and by the
/// child indices that lead to it, in the order [`types_of`] lists them.
pub(super) fn type_paths(node: &Syn, path: &mut Vec<u32>, found: &mut Vec<TypePath>) {
    if is_type_declaration(node)
        && let Some(name) = node.child("name")
    {
        found.push((name.text.clone(), path.clone()));
    }
    for (index, child) in node.children.iter().enumerate() {
        path.push(index as u32);
        type_paths(child, path, found);
        path.pop();
    }
}

/// The types `node` declares, itself included: those written, then those
/// Lombok generates (a builder class).
pub(super) fn nested_types(node: &Syn) -> Vec<&Syn> {
    let written: Vec<&Syn> = node
        .walk()
        .into_iter()
        .filter(|node| is_type_declaration(node))
        .collect();
    let generated = written
        .iter()
        .filter_map(|declaration| declaration.first("class_body"))
        .flat_map(|body| body.children.iter())
        .filter(|member| member.is_generated() && is_type_declaration(member));
    let generated: Vec<&Syn> = generated.collect();
    written.into_iter().chain(generated).collect()
}

/// Every type `file` declares, nested ones included, by name.
pub fn types_of(file: &FileView) -> Vec<(&str, &Syn)> {
    file.tree
        .walk()
        .into_iter()
        .filter(|node| is_type_declaration(node))
        .filter_map(|node| Some((node.child("name")?.text.as_str(), node)))
        .collect()
}

/// An anonymous class: `new Section() { … }` declares a type of its own.
pub fn is_anonymous_class(node: &Syn) -> bool {
    node.kind == "object_creation_expression" && node.first("class_body").is_some()
}

/// The paths to the type declarations below `node` that name a supertype,
/// and to its anonymous classes.
pub(super) fn extending_paths(node: &Syn, path: &mut Vec<u32>, found: &mut dyn FnMut(Vec<u32>)) {
    let names_a_supertype = is_type_declaration(node)
        && node.children.iter().any(|child| {
            matches!(
                child.kind.as_str(),
                "superclass" | "super_interfaces" | "extends_interfaces" | "interface_type_list"
            )
        });
    if names_a_supertype || is_anonymous_class(node) {
        found(path.clone());
    }
    for (index, child) in node.children.iter().enumerate() {
        path.push(index as u32);
        extending_paths(child, path, found);
        path.pop();
    }
}

/// The type nodes below `node` that no other type node holds.
pub(super) fn outermost_types(node: &Syn) -> Vec<&Syn> {
    let mut found = Vec::new();
    for child in &node.children {
        if matches!(
            child.kind.as_str(),
            "type_identifier" | "generic_type" | "scoped_type_identifier"
        ) {
            found.push(child);
        } else {
            found.extend(outermost_types(child));
        }
    }
    found
}

/// A declaration a call can mean.
pub(super) fn is_callable(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "annotation_type_element_declaration"
            | "function_declaration"
    )
}

pub fn is_type_declaration(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "annotation_type_declaration"
    )
}

/// One `import` of a file.
pub struct Import {
    /// The dotted name, without the `*` of an on-demand import.
    pub name: String,
    pub wildcard: bool,
    pub is_static: bool,
    /// Kotlin's `import a.B as C`: the name the file knows it by.
    pub alias: Option<String>,
}

impl Import {
    /// The name the file writes for what it imports: its alias, else the
    /// last segment of its name.
    pub(crate) fn visible_name(&self) -> &str {
        self.alias.as_deref().unwrap_or_else(|| self.last_segment())
    }

    pub(crate) fn last_segment(&self) -> &str {
        last_segment(&self.name)
    }

    /// Everything before the last segment: the package of a type import,
    /// the type of a static member import.
    pub(crate) fn qualifier(&self) -> &str {
        self.name.rsplit_once('.').map_or("", |(before, _)| before)
    }
}

pub(crate) fn imports(file: &FileView) -> Vec<Import> {
    file.tree
        .all("import_declaration")
        .map(|declaration| {
            let written = declaration.text.trim_start_matches("import").trim();
            let is_static = written.starts_with("static");
            let name = written
                .trim_start_matches("static")
                .trim()
                .trim_end_matches(';')
                .trim();
            // `com.other.Circle as Round`
            let (name, alias) = match name.split_once(" as ") {
                Some((name, alias)) => (name.trim(), Some(alias.trim().to_owned())),
                None => (name, None),
            };
            Import {
                wildcard: name.ends_with(".*"),
                name: name.trim_end_matches(".*").trim_end_matches('.').to_owned(),
                is_static,
                alias,
            }
        })
        .collect()
}

/// Whether `member` carries the `@Generated("lombok")` a delomboked
/// source writes on what Lombok made (`javax.annotation.Generated` or any
/// other `Generated`, its value given alone or as `value = …`).
pub fn is_lombok_generated(member: &Syn) -> bool {
    member.first("modifiers").is_some_and(|modifiers| {
        modifiers.children.iter().any(|annotation| {
            annotation.kind == "annotation"
                && annotation
                    .child("name")
                    .is_some_and(|name| name.text.rsplit('.').next() == Some("Generated"))
                && annotation
                    .walk()
                    .into_iter()
                    .any(|node| node.kind == "string_literal" && node.text == "\"lombok\"")
        })
    })
}

/// The members a type declaration holds, each with the identifier that
/// names it: a field declaration is one member per declarator.
pub fn members_of(declaration: &Syn) -> Vec<(&Syn, &Syn)> {
    let Some(body) = declaration.children.iter().find(|child| {
        matches!(
            child.kind.as_str(),
            "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
        )
    }) else {
        return components_of(declaration);
    };
    let mut members = components_of(declaration);
    for child in own_members(body) {
        match child.kind.as_str() {
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "enum_constant"
            | "annotation_type_element_declaration" => {
                if let Some(name) = child.child("name") {
                    members.push((child, name));
                }
            }
            "field_declaration" | "constant_declaration" => {
                for declarator in child.all("variable_declarator") {
                    if let Some(name) = declarator.child("name") {
                        members.push((child, name));
                    }
                }
            }
            _ => {}
        }
    }
    members.extend(recovered_members(body));
    members
}

/// The nodes of a type's body, not looking into the bodies it holds: a
/// nested class's, an enum constant's or an anonymous class's members, and
/// what a method declares, are not the type's.
pub(super) fn own_members(body: &Syn) -> Vec<&Syn> {
    let mut found = Vec::new();
    let mut pending: Vec<&Syn> = body.children.iter().rev().collect();
    while let Some(node) = pending.pop() {
        found.push(node);
        let another_body = matches!(
            node.kind.as_str(),
            "class_body"
                | "interface_body"
                | "enum_body"
                | "annotation_type_body"
                | "block"
                | "constructor_body"
                | "lambda_expression"
        );
        if !another_body {
            pending.extend(node.children.iter().rev());
        }
    }
    found
}

/// [`members_of`] as paths from `declaration`, so a snapshot can keep them.
pub(super) fn member_paths(declaration: &Syn) -> Vec<MemberPath> {
    let mut paths: HashMap<usize, Vec<u32>> = HashMap::new();
    let mut pending = vec![(declaration, Vec::new())];
    while let Some((node, path)) = pending.pop() {
        for (index, child) in node.children.iter().enumerate() {
            let mut below = path.clone();
            below.push(index as u32);
            pending.push((child, below));
        }
        paths.insert(std::ptr::from_ref(node) as usize, path);
    }
    let path_of = |node: &Syn| paths.get(&(std::ptr::from_ref(node) as usize)).cloned();
    members_of(declaration)
        .into_iter()
        .filter_map(|(member, name)| Some((name.text.clone(), path_of(member)?, path_of(name)?)))
        .collect()
}

/// The child indices that lead from `root` to `target`, a node of its tree:
/// only the children spanning `target` are entered, and a class body
/// holding members Lombok generates, which sit at their annotation,
/// outside the body.
pub(super) fn indices_to(root: &Syn, target: &Syn) -> Option<Vec<u32>> {
    if std::ptr::eq(root, target) {
        return Some(Vec::new());
    }
    root.children.iter().enumerate().find_map(|(index, child)| {
        let spans = child.start <= target.start && target.end <= child.end;
        let holds_generated =
            || child.kind == "class_body" && child.children.iter().any(Syn::is_generated);
        if !spans && !holds_generated() {
            return None;
        }
        let mut path = indices_to(child, target)?;
        path.insert(0, index as u32);
        Some(path)
    })
}

/// The node the child indices `path` lead to from `root`.
pub(super) fn at_path<'a>(root: &'a Syn, path: &[u32]) -> Option<&'a Syn> {
    path.iter()
        .try_fold(root, |node, index| node.children.get(*index as usize))
}

/// A member the parser could not finish: where a call is still being
/// typed, the declaration below it ends up inside an error — a parameter
/// list with the method's name somewhere in front of it.
pub(super) fn recovered_members(body: &Syn) -> Vec<(&Syn, &Syn)> {
    let nodes = body.walk();
    // Where each finished declaration's parameters start, looked up once
    // per parameter list: a large class has thousands of nodes.
    let owned: std::collections::BTreeSet<Position> = nodes
        .iter()
        .filter(|node| {
            // A lambda's or a record's parameters are not a method's.
            matches!(
                node.kind.as_str(),
                "method_declaration"
                    | "constructor_declaration"
                    | "lambda_expression"
                    | "record_declaration"
            )
        })
        .filter_map(|node| node.child("parameters"))
        .map(|own| own.start)
        .collect();
    let orphaned = nodes
        .iter()
        .filter(|node| node.kind == "formal_parameters")
        .filter(|parameters| !owned.contains(&parameters.start));
    orphaned
        .filter_map(|parameters| {
            let name = nodes
                .iter()
                .filter(|node| is_identifier(node) && node.end <= parameters.start)
                .max_by_key(|node| node.end)?;
            Some((*parameters, *name))
        })
        .collect()
}

/// The components a record declares: each is a field and an accessor.
pub fn components_of(declaration: &Syn) -> Vec<(&Syn, &Syn)> {
    declaration
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|child| child.kind == "formal_parameter")
                .filter_map(|component| Some((component, component.child("name")?)))
                .collect()
        })
        .unwrap_or_default()
}

/// The parameters a method or constructor declares.
/// For each parameter of a Kotlin function, whether it has a default value:
/// the `=` after it.
pub fn defaulted_parameters(declaration: &Syn) -> Vec<bool> {
    let Some(parameters) = declaration.child("parameters") else {
        return Vec::new();
    };
    let mut defaulted: Vec<bool> = Vec::new();
    for child in &parameters.children {
        match child.kind.as_str() {
            "formal_parameter" | "spread_parameter" => defaulted.push(false),
            "=" => {
                if let Some(last) = defaulted.last_mut() {
                    *last = true;
                }
            }
            _ => {}
        }
    }
    defaulted
}

/// The node of the element type written for a `String...` or `vararg`
/// parameter. A Kotlin one has a `type` field; a Java one does not.
// JLS 8.4.1: `final` and annotations are VariableModifiers, not the type.
pub(super) fn spread_type_node(parameter: &Syn) -> Option<&Syn> {
    parameter.child("type").or_else(|| {
        parameter.children.iter().find(|child| {
            !matches!(
                child.kind.as_str(),
                "modifiers" | "..." | "variable_declarator"
            ) && !child.kind.ends_with("comment")
        })
    })
}

pub(super) fn spread_element_type(parameter: &Syn) -> Option<Type> {
    spread_type_node(parameter).map(type_of_node)
}

pub fn parameters_of(declaration: &Syn) -> Vec<&Syn> {
    if declaration.kind == "formal_parameters" {
        return declaration
            .children
            .iter()
            .filter(|child| matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter"))
            .collect();
    }
    declaration
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|child| {
                    matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter")
                })
                .collect()
        })
        .unwrap_or_default()
}

/// What `node` declares in its own right: a local, a parameter, a pattern
/// variable, a loop variable, a caught exception, a resource.
pub(super) fn locals_of(node: &Syn) -> Vec<(&Syn, &Syn)> {
    let mut declarations = Vec::new();
    match node.kind.as_str() {
        "method_declaration" | "constructor_declaration" | "lambda_expression" => {
            for parameter in parameters_of(node) {
                // `String... names`: the name is its declarator's.
                let name = parameter.child("name").or_else(|| {
                    parameter
                        .children
                        .iter()
                        .find(|child| child.kind == "variable_declarator")
                        .and_then(|declarator| declarator.child("name"))
                });
                if let Some(name) = name {
                    declarations.push((parameter, name));
                }
            }
            // A lambda's untyped parameters: `x -> …` or `(a, b) -> …`. Only
            // the names themselves: an identifier deeper in a parameter list
            // is an annotation's or a type's name, not a declaration.
            match node.child("parameters") {
                Some(name) if name.kind == "identifier" => declarations.push((node, name)),
                Some(inferred) if inferred.kind == "inferred_parameters" => {
                    for name in &inferred.children {
                        if name.kind == "identifier" {
                            declarations.push((node, name));
                        }
                    }
                }
                _ => {}
            }
            if node.child("parameters").is_none()
                && let Some(name) = node
                    .children
                    .iter()
                    .find(|child| child.kind == "identifier")
            {
                declarations.push((node, name));
            }
        }
        "enhanced_for_statement" => {
            if let Some(name) = node.child("name") {
                declarations.push((node, name));
            }
        }
        // `{ x, y -> … }` of Kotlin.
        "lambda_literal" => {
            // `(a, b)` declares each of its names.
            for parameter in node
                .first("lambda_parameters")
                .into_iter()
                .flat_map(|list| list.children.iter())
                .flat_map(|parameter| match parameter.kind.as_str() {
                    "multi_variable_declaration" => parameter.children.iter().collect(),
                    _ => vec![parameter],
                })
                .filter(|parameter| parameter.kind == "variable_declaration")
            {
                if let Some(name) = parameter.first("identifier") {
                    declarations.push((parameter, name));
                }
            }
        }
        // A local of one `case` is in scope in the cases after it.
        "switch_block" => {
            for group in node
                .children
                .iter()
                .filter(|child| child.kind == "switch_block_statement_group")
            {
                for statement in group
                    .children
                    .iter()
                    .filter(|child| child.kind == "local_variable_declaration")
                {
                    for declarator in statement.all("variable_declarator") {
                        if let Some(name) = declarator.child("name") {
                            declarations.push((statement, name));
                        }
                    }
                }
            }
        }
        // `catch (ex: T) { … }` of Kotlin: the caught name is in scope in its block.
        "catch_block" => {
            if let Some(name) = node.child("name") {
                declarations.push((node, name));
            }
        }
        "catch_clause" => {
            for parameter in node.walk() {
                if parameter.kind == "catch_formal_parameter"
                    && let Some(name) = parameter.child("name")
                {
                    declarations.push((parameter, name));
                }
            }
        }
        _ => {}
    }
    for child in &node.children {
        match child.kind.as_str() {
            "local_variable_declaration" => {
                for declarator in child.all("variable_declarator") {
                    if let Some(name) = declarator.child("name") {
                        declarations.push((child, name));
                    }
                }
            }
            // A pattern's variable is declared by `instanceof` or a `case`:
            // a statement that writes neither is not walked.
            "expression_statement"
            | "if_statement"
            | "while_statement"
            | "for_statement"
            | "return_statement"
                if child.text.contains("instanceof") || child.text.contains("case") =>
            {
                for pattern in child.walk() {
                    match pattern.kind.as_str() {
                        "type_pattern" => {
                            let name = pattern.child("name").or_else(|| pattern.children.last());
                            declarations.extend(name.map(|name| (pattern, name)));
                        }
                        "instanceof_expression" => {
                            let name = pattern.child("name");
                            declarations.extend(name.map(|name| (pattern, name)));
                        }
                        "record_pattern_component" => {
                            let name = pattern
                                .children
                                .last()
                                .filter(|name| name.kind == "identifier");
                            declarations.extend(name.map(|name| (pattern, name)));
                        }
                        _ => {}
                    }
                }
            }
            "resource_specification" => {
                for resource in child.walk() {
                    if resource.kind == "resource"
                        && let Some(name) = resource.child("name")
                    {
                        declarations.push((resource, name));
                    }
                }
            }
            _ => {}
        }
    }
    declarations
}

/// The name of the type whose body `at` is in, innermost first, and its
/// declaration.
pub fn enclosing_type(tree: &Syn, at: Position) -> Option<(String, &Syn)> {
    let path = path_to(tree, at);
    path.into_iter()
        .rev()
        .find(|node| is_type_declaration(node))
        .and_then(|node| Some((node.child("name")?.text.clone(), node)))
}

/// Every node covering `at`, outermost first.
pub fn path_to(tree: &Syn, at: Position) -> Vec<&Syn> {
    let mut path = vec![tree];
    let mut current = tree;
    while let Some(child) = next_child(current, at) {
        path.push(child);
        current = child;
    }
    path
}

/// The `annotated_expression` siblings above `node` in `parent`, nearest
/// last: the annotations the grammar leaves outside a declaration (`@Target(…)`
/// or `@JvmName(…)` on a line of its own).
pub fn leading_annotations<'t>(parent: &'t Syn, node: &Syn) -> Vec<&'t Syn> {
    let Some(at) = parent
        .children
        .iter()
        .position(|child| std::ptr::eq(child, node))
    else {
        return Vec::new();
    };
    let mut leading: Vec<&Syn> = parent.children[..at]
        .iter()
        .rev()
        .take_while(|sibling| sibling.kind == "annotated_expression")
        .collect();
    leading.reverse();
    leading
}

/// The child to follow towards `at`: the one that holds it outright, and
/// only failing that the one that ends there — a position at the start of
/// a name is in the name, not in the `.` in front of it.
pub(super) fn next_child(node: &Syn, at: Position) -> Option<&Syn> {
    let written = || node.children.iter().filter(|child| !child.is_generated());
    written()
        .find(|child| child.start <= at && at < child.end)
        .or_else(|| written().find(|child| child.covers(at)))
}

/// The first expression among a node's children.
pub(super) fn first_expression(node: &Syn) -> Option<&Syn> {
    node.children
        .iter()
        .find(|child| !matches!(child.kind.as_str(), "(" | ")" | ";"))
}
