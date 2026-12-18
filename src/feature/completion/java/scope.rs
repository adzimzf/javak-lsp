use super::*;

/// The types a name may stand for: with no prefix, the file's own; with
/// one, every type of the workspace and its libraries starting with it.
pub(super) fn types(context: &Context<'_>) -> Vec<Offer> {
    ranked_types(context, false)
}

/// [`types`], each with JDT's relevance where `ranked`
/// ([`super::super::Offer::relevance`]): more for a type the file names without an
/// import (`java.lang`'s most), less for one of the JDK's internals, and
/// more where it is spelled as the prefix is.
pub(super) fn ranked_types(context: &Context<'_>, ranked: bool) -> Vec<Offer> {
    // JDT's relevance of each type found, by its qualified name.
    let mut relevances: std::collections::HashMap<String, i32> = std::collections::HashMap::new();
    // Each name with the qualified name of the type it is, where known:
    // types of one name in different packages are offered each.
    let mut names: Vec<(String, Option<String>)> = Vec::new();
    // The library member types (`java.util.Locale.IsoCountryCode`) that
    // are offered with the import naming them.
    let mut member_imports: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut add = |name: &str, qualified: Option<String>| {
        let known = names.iter().any(|(known, known_qualified)| {
            known == name
                && (known_qualified.is_none()
                    || qualified.is_none()
                    || *known_qualified == qualified)
        });
        if !known {
            names.push((name.to_owned(), qualified));
        }
    };
    let snapshot = context.snapshot;
    // Ranked as jdtls lists them, by label: an inner class of a generic
    // type the cursor is in is `Shapes<T>.Inner`, beside `Shapes<T>`.
    let mut ranks: Vec<(String, String)> = Vec::new();
    let mut parameters: Vec<String> = Vec::new();
    let mut recovered: Vec<(String, super::super::ItemKind)> = Vec::new();
    let mut recovered_package: Option<String> = None;
    if context.prefix.is_empty() {
        for (name, declaration) in types_of(context.file) {
            if ranked {
                relevances.insert(
                    snapshot.qualified_type_name(context.file, declaration),
                    type_relevance("", true, false, false),
                );
            }
            add(
                name,
                Some(snapshot.qualified_type_name(context.file, declaration)),
            );
            if let Some(outer) = generic_outer(context, declaration) {
                ranks.push((name.to_owned(), format!("{outer}.{name}")));
            }
        }
        // A type the parser could not close is still its kind, in the
        // file's package.
        let package = snapshot
            .package(context.file)
            .filter(|package| !package.is_empty());
        for (name, kind) in recovered_types(&context.file.tree) {
            recovered.push((name.clone(), kind));
            add(&name, None);
        }
        recovered_package = package;
        // The type parameters in scope are types too.
        for node in &context.path {
            let Some(declared) = node.child("type_parameters") else {
                continue;
            };
            for parameter in declared.all("type_parameter") {
                if let Some(named) = parameter.children.iter().find(|child| is_identifier(child))
                    && !parameters.contains(&named.text)
                {
                    parameters.push(named.text.clone());
                }
            }
        }
    } else {
        // The libraries' types come from their index below, in its order,
        // whichever of their files happen to be read already.
        let libraries_indexed = snapshot.libraries().is_some();
        let own_package = snapshot.package(context.written).unwrap_or_default();
        let imported = imports(context.written);
        for file in snapshot
            .files
            .iter()
            .filter(|file| !(file.library && libraries_indexed))
        {
            let package = snapshot.package(file).unwrap_or_default();
            for (name, declaration) in types_of(file) {
                if names_a_type_by(name, context.prefix) {
                    let qualified = snapshot.qualified_type_name(file, declaration);
                    let own = package == own_package;
                    let named = imported.iter().any(|import| {
                        !import.is_static
                            && (import.name == qualified
                                || (import.wildcard && import.name == package))
                    });
                    if ranked {
                        relevances.insert(
                            qualified.clone(),
                            type_relevance(&package, own, named, false),
                        );
                    }
                    add(name, Some(qualified));
                }
            }
        }
        if let Some(libraries) = snapshot.libraries() {
            let imported = imports(context.written);
            let own_package = snapshot.package(context.written).unwrap_or_default();
            let top_level = libraries.types_starting_in_packages(context.prefix);
            let members = libraries.member_types_starting_in_containers(context.prefix);
            for (member, (name, mut packages)) in top_level
                .into_iter()
                .map(|found| (false, found))
                .chain(members.into_iter().map(|found| (true, found)))
            {
                // jdtls ranks the types of a name alike but for one the file
                // names without an import (first) and an internal one of the
                // JDK's (`com.sun.…`, last); alike, by package.
                let imports_it = |package: &str| {
                    imported.iter().any(|import| {
                        !import.is_static
                            && if import.wildcard {
                                import.name == package
                            } else {
                                import.name == format!("{package}.{name}")
                            }
                    })
                };
                let named_already =
                    |package: &str| package == own_package || package == "java.lang" || imports_it(package);
                packages.sort_by_cached_key(|package| {
                    (
                        !named_already(package),
                        is_internal_package(package),
                        package.clone(),
                    )
                });
                for package in packages {
                    let qualified = if package.is_empty() {
                        name.clone()
                    } else {
                        format!("{package}.{name}")
                    };
                    // A member type is named by an import of its own,
                    // unless the file has it by name or on demand.
                    if member
                        && !imported.iter().any(|import| {
                            !import.is_static
                                && import.name == *if import.wildcard { &package } else { &qualified }
                        })
                    {
                        member_imports.insert(qualified.clone());
                    }
                    if ranked {
                        let relevance = type_relevance(
                            &package,
                            package == own_package,
                            imports_it(&package),
                            is_internal_package(&package),
                        );
                        relevances.insert(qualified.clone(), relevance);
                    }
                    add(&name, Some(qualified));
                }
            }
        }
    }
    let mut offers: Vec<Offer> = names
        .into_iter()
        .map(|(name, qualified)| {
            let ranked_name = ranks
                .iter()
                .find(|(known, _)| *known == name)
                .map_or(name.clone(), |(_, rank)| rank.clone());
            let imports_member = qualified
                .as_ref()
                .is_some_and(|qualified| member_imports.contains(qualified));
            let shown = recovered
                .iter()
                .find(|(known, _)| *known == name && qualified.is_none())
                .map(|(_, kind)| super::super::Shown {
                    kind: Some(*kind),
                    description: recovered_package.clone(),
                    detail: Some(
                        recovered_package
                            .as_ref()
                            .map_or(name.clone(), |package| format!("{package}.{name}")),
                    ),
                    ..super::super::Shown::default()
                })
                .unwrap_or_default();
            let shown = super::super::Shown {
                import: imports_member
                    .then(|| qualified.as_ref().map(|qualified| format!("import {qualified};\n")))
                    .flatten(),
                ..shown
            };
            let relevance = qualified
                .as_ref()
                .and_then(|qualified| relevances.get(qualified))
                .map(|relevance| relevance + super::super::relevance::case(&name, context.prefix));
            Offer {
                rank: format!("{TYPE}{ranked_name}"),
                name,
                kind: super::super::OfferKind::Type,
                qualified,
                shown,
                relevance,
                ..Offer::default()
            }
        })
        .collect();
    if ranked && !context.prefix.is_empty() {
        leave_out_unreachable(context, &mut offers);
    }
    offers.extend(parameters.into_iter().map(|name| Offer {
        rank: format!("{TYPE}{name}"),
        kind: super::super::OfferKind::Type,
        shown: super::super::Shown {
            kind: Some(super::super::ItemKind::Class),
            detail: Some(name.clone()),
            ..super::super::Shown::default()
        },
        name,
        ..Offer::default()
    }));
    offers
}

/// How many types of the library a list may need: every proposal a list
/// can hold is among the first of them, in JDT's order, that the file can
/// name (and each type may stand for a few: its constructors).
const REACHABLE_TYPES_LOOKED_AT: usize = 2 * (super::super::MAX_PROPOSALS + 1);

/// Leaves out the library types the file cannot name, a package-private
/// one of another package (`java.lang.AbstractStringBuilder`), which
/// jdtls's search never offers. Only the first types in JDT's order are
/// read for that, the rest of a long list ranks below what a list holds.
fn leave_out_unreachable(context: &Context<'_>, offers: &mut Vec<Offer>) {
    let snapshot = context.snapshot;
    let mut order: Vec<usize> = (0..offers.len()).collect();
    let name_of = |offer: &Offer| offer.qualified.clone().unwrap_or_else(|| offer.name.clone());
    order.sort_by(|&left, &right| {
        offers[right]
            .relevance
            .cmp(&offers[left].relevance)
            .then_with(|| {
                super::super::jdt_name_order(&name_of(&offers[left]), &name_of(&offers[right]))
            })
    });
    let mut dropped = vec![false; offers.len()];
    let mut reachable = 0;
    for index in order {
        if reachable >= REACHABLE_TYPES_LOOKED_AT {
            dropped[index] = true;
            continue;
        }
        let hidden = offers[index]
            .qualified
            .as_deref()
            .and_then(|qualified| snapshot.type_named(qualified, context.written))
            .is_some_and(|found| {
                found.file.library && !snapshot.library_member_accessible(&found, context.written)
            });
        if hidden {
            dropped[index] = true;
        } else {
            reachable += 1;
        }
    }
    let mut index = 0;
    offers.retain(|_| {
        index += 1;
        !dropped[index - 1]
    });
}

/// The name of the generic class around an inner class `declaration`
/// the cursor is in, as jdtls labels the inner one by it.
pub(super) fn generic_outer(context: &Context<'_>, declaration: &Syn) -> Option<String> {
    if declaration.kind != "class_declaration"
        || declaration.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "static")
        })
    {
        return None;
    }
    let outer = path_to(&context.file.tree, declaration.start)
        .into_iter()
        .rev()
        .find(|node| node.start < declaration.start && is_type_declaration(node))?;
    let at = context.name.start;
    (outer.kind == "class_declaration"
        && outer.child("type_parameters").is_some()
        && outer.start <= at
        && at <= outer.end)
        .then(|| outer.child("name").map(|named| named.text.clone()))
        .flatten()
}

/// The types a file declares where the parser could not read the
/// declaration: `class Name {` left open.
pub(super) fn recovered_types(tree: &Syn) -> Vec<(String, super::super::ItemKind)> {
    let mut names = Vec::new();
    for node in tree.walk() {
        if node.kind != "ERROR" {
            continue;
        }
        for pair in node.children.windows(2) {
            let kind = match pair[0].kind.as_str() {
                "class" => super::super::ItemKind::Class,
                "interface" => super::super::ItemKind::Interface,
                "enum" => super::super::ItemKind::Enum,
                "record" => super::super::ItemKind::Struct,
                _ => continue,
            };
            if is_identifier(&pair[1]) && pair[1].text != PROBE {
                names.push((pair[1].text.clone(), kind));
            }
        }
    }
    names
}

/// A name in scope, with what is known of its type.
pub(super) struct Value<'a> {
    pub(super) offer: Offer,
    pub(super) is_void: bool,
    pub(super) found: Option<Found<'a>>,
}

impl Value<'_> {
    /// JDT's relevance of the name, as one in scope: written without a
    /// qualifier, spelled as the prefix is, and giving what the place wants
    /// (exactly, or as a subtype) where it wants a value of a type.
    pub(super) fn weigh(&mut self, context: &Context<'_>, expected: &[Type]) {
        use super::super::relevance;
        let spelled = self.offer.alias.as_deref().unwrap_or(&self.offer.name);
        let mut weight =
            relevance::BASE + relevance::UNQUALIFIED + relevance::spelling(spelled, context.prefix);
        if !expected.is_empty() {
            if self.is_void {
                weight += relevance::VOID;
            } else if let Some(written) = self
                .found
                .as_ref()
                .and_then(|found| context.snapshot.type_of_declaration(found))
            {
                if expected.iter().any(|wanted| written.written() == wanted.written()) {
                    weight += relevance::EXACT_EXPECTED_TYPE;
                } else if expected.iter().any(|wanted| assignable(context, &written, wanted)) {
                    weight += relevance::EXPECTED_TYPE;
                }
            }
        }
        self.offer.relevance = Some(weight);
    }

    pub(super) fn converts_to(&self, context: &Context<'_>, expected: &Type) -> bool {
        let Some(found) = &self.found else {
            return false;
        };
        context
            .snapshot
            .type_of_declaration(found)
            .is_some_and(|written| assignable(context, &written, expected))
    }
}

/// Whether a value of type `from` may be given where `to` is wanted.
pub(super) fn assignable(context: &Context<'_>, from: &Type, to: &Type) -> bool {
    assignable_in(context, context.file, from, to)
}

/// Whether a value of type `from`, named as `file` writes it, may be given
/// where `to` is wanted.
pub(super) fn assignable_in(
    context: &Context<'_>,
    file: &FileView,
    from: &Type,
    to: &Type,
) -> bool {
    if from.dimensions != to.dimensions {
        return to.name == "Object" && to.dimensions == 0;
    }
    if from.name == to.name || boxed(&from.name) == boxed(&to.name) {
        return true;
    }
    if PRIMITIVE_LIKE.contains(&from.name.as_str()) {
        return to.name == "Object" || to.name == "Number" && !is_primitive(&from.name);
    }
    if to.name == "Object" {
        return true;
    }
    let Some(declaration) = context.snapshot.of_type(from, file) else {
        return false;
    };
    context
        .snapshot
        .with_supertypes(&declaration)
        .iter()
        .any(|above| above.name.text == to.name)
}

pub(super) fn is_primitive(name: &str) -> bool {
    name.starts_with(|character: char| character.is_lowercase())
}

/// A primitive's box, any other type itself.
pub(super) fn boxed(name: &str) -> &str {
    match name {
        "boolean" => "Boolean",
        "byte" => "Byte",
        "char" => "Character",
        "short" => "Short",
        "int" => "Integer",
        "long" => "Long",
        "float" => "Float",
        "double" => "Double",
        other => other,
    }
}

/// The locals and parameters in scope, then the members of the classes
/// around the cursor: fields, then methods. The variable whose value is
/// being written is not offered.
pub(super) fn in_scope<'a>(context: &Context<'a>) -> Vec<Value<'a>> {
    let Context {
        snapshot,
        file,
        name,
        ..
    } = context;
    let at = name.start;
    let declaring = declaring(context);
    let mut values = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut locals: Vec<(String, Option<String>)> = snapshot
        .names_in_scope(file, at)
        .into_iter()
        .map(|name| (name, None))
        .collect();
    locals.extend(
        recovered_locals(context)
            .into_iter()
            .map(|(name, written)| (name, Some(written))),
    );
    for (local, recovered_type) in locals {
        if declaring.as_deref() == Some(local.as_str()) || seen.contains(&local) {
            continue;
        }
        seen.push(local.clone());
        let found = snapshot.name_in_scope(&local, file, at);
        let shown = found.as_ref().map_or_else(
            || super::super::Shown {
                kind: Some(super::super::ItemKind::Variable),
                description: recovered_type.clone(),
                ..super::super::Shown::default()
            },
            |found| super::super::shown::variable(snapshot, file, found),
        );
        values.push(Value {
            found,
            offer: Offer {
                rank: format!("{LOCAL}{local}"),
                name: local,
                kind: super::super::OfferKind::Local,
                shown,
                ..Offer::default()
            },
            is_void: false,
        });
    }
    let enclosing = path_to(&file.tree, at)
        .into_iter()
        .rev()
        .filter(|node| is_type_declaration(node))
        .filter_map(|node| snapshot.type_named(&node.child("name")?.text, file))
        .collect::<Vec<_>>();
    // In a static method, the innermost type's instance members are not
    // there to name.
    let in_static = path_to(&file.tree, at)
        .into_iter()
        .rev()
        .take_while(|node| !is_type_declaration(node))
        .any(|node| {
            // A static method written without its return type is read as
            // a constructor (`public static boo(…)`).
            matches!(
                node.kind.as_str(),
                "method_declaration" | "constructor_declaration" | "static_initializer"
            ) && (node.kind == "static_initializer"
                || node.first("modifiers").is_some_and(|modifiers| {
                    modifiers
                        .text
                        .split_whitespace()
                        .any(|word| word == "static")
                }))
        });
    let locals_seen = seen.clone();
    for (depth, owner) in enclosing.into_iter().enumerate() {
        for (member, named, owner) in own_members(context, &owner, Wanted::Everything) {
            // A local hides a field of its name; jdtls offers the field as
            // `this.name`.
            if depth == 0
                && !in_static
                && member.kind == "field_declaration"
                && !is_static_member(member)
                && locals_seen.contains(&named.text)
            {
                let found = Found {
                    file: owner.file,
                    node: member,
                    name: named,
                    bindings: owner.bindings.clone(),
                };
                let mut offer = member_offer(context, &owner, &found, FIELD);
                let spelled = format!("this.{}", named.text);
                for proposed in &mut offer.declarations {
                    if let Some(detail) = proposed.shown.detail.as_mut() {
                        *detail = detail.replacen(
                            &format!(".{} ", named.text),
                            &format!(".{spelled} "),
                            1,
                        );
                    }
                }
                offer.rank = format!("{FIELD}{spelled}");
                offer.alias = Some(named.text.clone());
                offer.name = spelled;
                values.push(Value {
                    offer,
                    is_void: false,
                    found: Some(found),
                });
                continue;
            }
            if seen.contains(&named.text) {
                continue;
            }
            if depth == 0 && in_static && !is_static_member(member) {
                continue;
            }
            seen.push(named.text.clone());
            let is_method = member.kind == "method_declaration";
            let found = Found {
                file: owner.file,
                node: member,
                name: named,
                bindings: owner.bindings.clone(),
            };
            values.push(Value {
                offer: member_offer(
                    context,
                    &owner,
                    &found,
                    if is_method { METHOD } else { FIELD },
                ),
                is_void: is_method
                    && member
                        .child("type")
                        .is_some_and(|written| written.text == "void"),
                found: Some(Found {
                    file: owner.file,
                    node: member,
                    name: named,
                    bindings: owner.bindings.clone(),
                }),
            });
        }
    }
    values
}

/// A member of `owner` offered by name, every overload of a method its
/// own proposal, as jdtls offers it.
pub(super) fn member_offer(
    context: &Context<'_>,
    owner: &Found<'_>,
    found: &Found<'_>,
    group: char,
) -> Offer {
    let snapshot = context.snapshot;
    let named = &found.name.text;
    let is_method = found.node.kind == "method_declaration";
    let declarations = if is_method {
        let mut overloads: Vec<super::super::Proposed> = Vec::new();
        let mut signatures: Vec<Vec<String>> = Vec::new();
        for (index, (member, other)) in members_of(owner.node).into_iter().enumerate() {
            if member.kind != "method_declaration" || other.text != *named {
                continue;
            }
            let overload = Found {
                file: owner.file,
                node: member,
                name: other,
                bindings: owner.bindings.clone(),
            };
            let signature = snapshot.erased_parameter_types(&overload);
            if signatures.contains(&signature) {
                continue;
            }
            signatures.push(signature);
            overloads.push(proposed_method(context, owner, &overload, index));
        }
        overloads
    } else {
        vec![super::super::Proposed {
            shown: super::super::shown::field(snapshot, context.file, owner, found),
            deprecated: super::super::shown::deprecated(found.node),
            ..super::super::Proposed::default()
        }]
    };
    Offer {
        name: named.clone(),
        rank: format!("{group}{named}"),
        kind: if is_method {
            super::super::OfferKind::Method
        } else {
            super::super::OfferKind::Field
        },
        declarations,
        ..Offer::default()
    }
}

/// One overload of a method, as a proposal shows it.
pub(super) fn proposed_method(
    context: &Context<'_>,
    owner: &Found<'_>,
    found: &Found<'_>,
    index: usize,
) -> super::super::Proposed {
    // JDT writes a parameter's type arguments without spaces.
    let written: Vec<String> = context
        .snapshot
        .parameters_written(found)
        .iter()
        .map(|parameter| crate::feature::signature::jdt_written(parameter))
        .collect();
    let (shown, names) = super::super::shown::method(context.snapshot, owner, found, &written);
    super::super::Proposed {
        returns: context.snapshot.return_written(found),
        parameters: Some(written),
        names,
        shown,
        deprecated: super::super::shown::deprecated(found.node),
        index,
        ..super::super::Proposed::default()
    }
}

/// Locals the parser could not read as declarations: `String s` before
/// the placeholder in a statement it gave up on.
pub(super) fn recovered_locals(context: &Context<'_>) -> Vec<(String, String)> {
    let at = context.name.start;
    let mut names = Vec::new();
    for node in context.path.iter().filter(|node| node.kind == "ERROR") {
        for pair in node.children.windows(2) {
            let is_type = matches!(
                pair[0].kind.as_str(),
                "type_identifier"
                    | "generic_type"
                    | "integral_type"
                    | "floating_point_type"
                    | "boolean_type"
                    | "array_type"
                    | "scoped_type_identifier"
            );
            if is_type && pair[1].kind == "identifier" && pair[1].end <= at && pair[1].text != PROBE
            {
                names.push((pair[1].text.clone(), pair[0].text.clone()));
            }
        }
    }
    names
}

/// The variable whose initializer the placeholder is in.
pub(super) fn declaring(context: &Context<'_>) -> Option<String> {
    context
        .path
        .iter()
        .rev()
        .find(|node| {
            node.kind == "variable_declarator"
                && node
                    .child("value")
                    .is_some_and(|value| value.covers(context.name.start))
        })
        .and_then(|declarator| declarator.child("name"))
        .map(|named| named.text.clone())
        .or_else(|| written_declaration(context).map(|(_, name)| name))
}

/// `Type name = ` written right before the placeholder, in a statement
/// the parser could not read, possibly across a line comment:
/// `Object variable = |//`.
pub(super) fn written_declaration(context: &Context<'_>) -> Option<(Type, String)> {
    let before = text_before(context);
    let statement = before
        .rsplit([';', '{', '}'])
        .next()?
        .lines()
        .map(|line| line.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ");
    let mut statement = statement.trim_end();
    if ends_with_word(statement, "new") {
        statement = statement[..statement.len() - 3].trim_end();
    }
    let statement = statement.strip_suffix('=')?.trim_end();
    let name_start = statement
        .rfind(|character: char| {
            !(character.is_alphanumeric() || character == '_' || character == '$')
        })
        .map_or(0, |at| at + 1);
    let name = &statement[name_start..];
    let written = statement[..name_start].trim();
    let written = written
        .split_whitespace()
        .filter(|word| {
            !matches!(
                *word,
                "final" | "static" | "private" | "public" | "protected"
            )
        })
        .collect::<Vec<_>>()
        .join(" ");
    let is_type = !written.is_empty()
        && written
            .chars()
            .all(|character| character.is_alphanumeric() || "_$.<>[], ?".contains(character));
    if name.is_empty() || !is_type || written.contains(' ') && !written.contains('<') {
        return None;
    }
    Some((written_type(&written), name.to_owned()))
}

/// A type as it is written: `java.util.List<String>[]` is a `List` of
/// `String` with a dimension.
pub(super) fn written_type(written: &str) -> Type {
    let written = written.trim();
    let dimensions = written.matches("[]").count();
    let without_dimensions = written.trim_end_matches("[]").trim();
    let (raw, arguments) = match without_dimensions.split_once('<') {
        Some((raw, rest)) => (
            raw,
            rest.rsplit_once('>')
                .map_or(rest, |(inside, _)| inside),
        ),
        None => (without_dimensions, ""),
    };
    let raw = raw.trim();
    Type {
        name: raw.rsplit('.').next().unwrap_or(raw).to_owned(),
        arguments: split_arguments(arguments)
            .into_iter()
            .map(written_argument)
            .collect(),
        dimensions,
        ..Type::default()
    }
}

/// The type arguments between the angle brackets of a written type, split
/// at the commas that are not inside brackets of their own.
fn split_arguments(inside: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (at, character) in inside.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&inside[start..at]);
                start = at + 1;
            }
            _ => {}
        }
    }
    parts.push(&inside[start..]);
    parts
        .into_iter()
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect()
}

/// One type argument as it is written, a bounded wildcard
/// (`? extends Number`) being its bound.
fn written_argument(written: &str) -> Type {
    for (opening, wildcard) in [("? extends ", "? extends "), ("? super ", "? super ")] {
        if let Some(bound) = written.strip_prefix(opening) {
            return Type {
                wildcard: Some(wildcard),
                ..written_type(bound)
            };
        }
    }
    written_type(written)
}

/// The members a type and its supertypes declare that the file may name,
/// without those of the types nested in them, nearest first.
/// Whether a member belongs to its type, not to an instance of it.
pub(super) fn is_static_member(member: &Syn) -> bool {
    member.kind == "enum_constant"
        || matches!(
            member.kind.as_str(),
            "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration"
        )
        || member.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "static")
        })
}

/// `of` and its supertypes, those no `extends` names included: a class
/// extending nothing extends `Object`, a record `Record`, an enum `Enum`.
pub(super) fn with_implicit_supertypes<'a>(
    context: &Context<'a>,
    of: &Found<'a>,
) -> Vec<Found<'a>> {
    let snapshot = context.snapshot;
    let mut family = snapshot.with_supertypes(of);
    if !matches!(
        of.node.kind.as_str(),
        "class_declaration" | "record_declaration" | "enum_declaration"
    ) {
        return family;
    }
    let reaches = |family: &[Found<'_>], name: &str| {
        family
            .iter()
            .any(|found| snapshot.qualified_type_name(found.file, found.node) == name)
    };
    if reaches(&family, "java.lang.Object") {
        return family;
    }
    let root = match of.node.kind.as_str() {
        "record_declaration" => Some("java.lang.Record"),
        "enum_declaration" => Some("java.lang.Enum"),
        _ => None,
    };
    for name in root.into_iter().chain(["java.lang.Object"]) {
        if !reaches(&family, name)
            && let Some(found) = snapshot.type_named(name, context.file)
        {
            family.push(found);
        }
    }
    family
}

pub(super) fn own_members<'a>(
    context: &Context<'a>,
    of: &Found<'a>,
    wanted: Wanted,
) -> Vec<(&'a Syn, &'a Syn, Found<'a>)> {
    let mut found = Vec::new();
    for owner in with_implicit_supertypes(context, of) {
        let nested: Vec<(Position, Position)> = body_of(owner.node)
            .map(|body| {
                body.walk()
                    .into_iter()
                    .skip(1)
                    .filter(|node| {
                        matches!(
                            node.kind.as_str(),
                            "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
                        )
                    })
                    .map(|node| (node.start, node.end))
                    .collect()
            })
            .unwrap_or_default();
        for (member, named) in members_of(owner.node) {
            if nested
                .iter()
                .any(|(start, end)| *start <= member.start && member.end <= *end)
            {
                continue;
            }
            if matches!(
                member.kind.as_str(),
                "constructor_declaration" | "compact_constructor_declaration"
            ) {
                continue;
            }
            let is_static = member.text.contains("static") || member.kind == "enum_constant";
            let offered = match wanted {
                Wanted::Static => is_static,
                Wanted::Instance => member.kind != "enum_constant",
                Wanted::Everything => true,
            };
            // Named without a receiver, a member is the type's own, its
            // supertypes' protected ones (`Object`'s `clone`) included.
            let inherited = matches!(wanted, Wanted::Everything)
                && member.first("modifiers").is_some_and(|modifiers| {
                    modifiers
                        .text
                        .split_whitespace()
                        .any(|word| word == "protected")
                });
            if offered
                && (inherited
                    // An enum's constants are as public as the enum.
                    || member.kind == "enum_constant"
                    || super::super::reachable(context.snapshot, context.file, &owner, member))
            {
                found.push((member, named, owner.clone()));
            }
        }
    }
    found
}

pub(super) fn body_of(declaration: &Syn) -> Option<&Syn> {
    declaration.children.iter().find(|child| {
        matches!(
            child.kind.as_str(),
            "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::written_type;

    #[test]
    fn a_written_type_keeps_its_arguments_and_dimensions() {
        let list = written_type("java.util.List<Map<String, ? extends Number>>[]");
        assert_eq!(list.name, "List");
        assert_eq!(list.dimensions, 1);
        assert_eq!(list.arguments.len(), 1);
        let map = &list.arguments[0];
        assert_eq!(map.name, "Map");
        assert_eq!(map.arguments.len(), 2);
        assert_eq!(map.arguments[1].name, "Number");
        assert_eq!(map.arguments[1].wildcard, Some("? extends "));
    }

    #[test]
    fn a_written_type_without_arguments_has_none() {
        let name = written_type("String");
        assert_eq!(name.name, "String");
        assert!(name.arguments.is_empty());
    }
}
