use super::*;

/// In a `package` or `import` declaration, the dotted name written up to
/// the cursor: `com.dem` of `import com.dem|`.
pub(super) fn dotted_prefix(path: &[&Syn], prefix: &str) -> Option<String> {
    let declaration = path.iter().position(|node| {
        matches!(
            node.kind.as_str(),
            "package_declaration" | "import_declaration"
        )
    })?;
    let dotted = path[declaration + 1..]
        .iter()
        .find(|node| node.kind == "scoped_identifier")?;
    let before = dotted.text.split(PROBE).next()?;
    Some(format!("{before}{prefix}"))
}

/// Whether the name stands alone in a type's body, where a member is
/// being declared.
pub(super) fn starts_a_member(path: &[&Syn], name: &Syn) -> bool {
    let is_body = |node: &Syn| {
        matches!(
            node.kind.as_str(),
            "class_body" | "interface_body" | "enum_body"
        )
    };
    let Some(at) = path
        .iter()
        .rposition(|node| node.start == name.start && node.kind == name.kind)
    else {
        return false;
    };
    match at.checked_sub(1).map(|parent| path[parent]) {
        Some(parent) if is_body(parent) => true,
        // The name alone, or the name and the `}`s of what the parser could
        // not close after it (an anonymous class's body in a block).
        Some(parent)
            if parent.kind == "ERROR"
                && parent
                    .children
                    .first()
                    .is_some_and(|first| first.start == name.start)
                && parent.children[1..].iter().all(|child| child.kind == "}") =>
        {
            at.checked_sub(2)
                .is_some_and(|grandparent| is_body(path[grandparent]))
        }
        _ => false,
    }
}

/// `package` and the rest, where a declaration or a member can start.
pub(super) fn keywords(file: &FileView, path: &[&Syn]) -> Vec<Offer> {
    let language = features(file.language);
    let in_a_body = path.iter().any(|node| {
        matches!(
            node.kind.as_str(),
            "class_body" | "interface_body" | "enum_body"
        )
    });
    let in_a_block = path.iter().any(|node| node.kind == "block");
    let words = if in_a_block {
        &[][..]
    } else if in_a_body {
        language.member_keywords()
    } else {
        language.file_keywords()
    };
    words
        .iter()
        .map(|word| Offer {
            name: (*word).to_owned(),
            rank: format!("9{word}"),
            kind: OfferKind::Keyword,
            ..Offer::default()
        })
        .collect()
}

/// The receiver a `receiver.name` is read from: whatever stands before
/// the dot, whichever shape the parser gave the half-written expression
/// (a broken `a.b` is a scoped name rather than a field access).
pub(super) fn receiver_of<'a>(path: &[&'a Syn], name: &Syn) -> Option<&'a Syn> {
    let parent = path.iter().rev().find(|node| {
        node.children
            .iter()
            .any(|child| child.start == name.start && child.kind == name.kind)
    })?;
    let mut at = parent
        .children
        .iter()
        .position(|child| child.start == name.start && child.kind == name.kind)?;
    // JLS 15.12: type arguments may stand between the dot and the method
    // name (`Collections.<String>name()`), so they are skipped.
    if at >= 1 && parent.children[at - 1].kind == "type_arguments" {
        at -= 1;
    }
    if at < 2 || parent.children[at - 1].kind != "." {
        return None;
    }
    Some(&parent.children[at - 2])
}

/// The type arguments written between the dot and the name of a call
/// (`Collections.<String>name()`), in order. Empty when none are written.
pub(super) fn explicit_type_arguments(path: &[&Syn], name: &Syn) -> Vec<Type> {
    let Some(parent) = path.iter().rev().find(|node| {
        node.children
            .iter()
            .any(|child| child.start == name.start && child.kind == name.kind)
    }) else {
        return Vec::new();
    };
    let Some(at) = parent
        .children
        .iter()
        .position(|child| child.start == name.start && child.kind == name.kind)
    else {
        return Vec::new();
    };
    match at.checked_sub(1).map(|before| &parent.children[before]) {
        Some(written) if written.kind == "type_arguments" => written
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | ","))
            .map(crate::feature::semantic::type_of_node)
            .collect(),
        _ => Vec::new(),
    }
}

/// The type a receiver has. A receiver written next to a name the parser
/// could not place is read as a type name rather than as a variable, so a
/// name in scope is looked up before the expression rules are tried; a
/// dotted name is a member of the type its qualifier names.
pub(super) fn type_of_receiver(
    snapshot: &Snapshot,
    file: &FileView,
    receiver: &Syn,
) -> Option<Type> {
    if is_identifier(receiver)
        && let Some(found) = snapshot.name_in_scope(&receiver.text, file, receiver.start)
        && !is_type_declaration(found.node)
    {
        return snapshot.type_of_declaration(&found);
    }
    if is_dotted_name(receiver) {
        let (qualifier, last) = receiver.text.rsplit_once('.')?;
        let owner = snapshot.type_named(qualifier.trim(), file)?;
        let member = snapshot.member(&owner, last.trim(), None)?;
        return snapshot.type_of_declaration(&member);
    }
    snapshot.type_of_expression(receiver, file)
}

/// `a.b.c` the parser read as a name rather than as an expression.
pub(super) fn is_dotted_name(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "scoped_type_identifier" | "scoped_identifier"
    )
}

/// Whether a value of type `returns` is a supertype or a subtype of the
/// `cast` type: what JDT ranks first for `(NodeList) expression.|`, where
/// the value may be narrowed or widened.
pub(super) fn castable(snapshot: &Snapshot, from: &FileView, cast: &str, returns: &str) -> bool {
    let bare = |written: &str| {
        written
            .split('<')
            .next()
            .unwrap_or(written)
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or(written)
            .to_owned()
    };
    let (cast, returns) = (bare(cast), bare(returns));
    let reference = |name: &str| name.starts_with(|character: char| character.is_uppercase());
    if !reference(&cast) || !reference(&returns) || returns.ends_with(']') {
        return false;
    }
    if returns == "Object" {
        return true;
    }
    let below = |lower: &str, upper: &str| {
        snapshot.type_named(lower, from).is_some_and(|declaration| {
            snapshot
                .with_supertypes(&declaration)
                .iter()
                .any(|above| above.name.text == upper)
        })
    };
    below(&cast, &returns) || below(&returns, &cast)
}

/// Whether the primitive `lower` widens to the primitive `upper`
/// (`int` to `double`), a different one.
pub(super) fn widens_to(lower: &str, upper: &str) -> bool {
    const ORDER: [&str; 6] = ["byte", "short", "int", "long", "float", "double"];
    let rank = |name: &str| ORDER.iter().position(|known| *known == name);
    match (lower, rank(lower), rank(upper)) {
        ("char", _, Some(to)) => to >= 2,
        (_, Some(from), Some(to)) => from < to,
        _ => false,
    }
}

/// Whether the type written `lower` is a proper subtype of the one written
/// `upper`, by their simple names.
pub(super) fn below_type(snapshot: &Snapshot, from: &FileView, lower: &str, upper: &str) -> bool {
    let bare = |written: &str| {
        written
            .split('<')
            .next()
            .unwrap_or(written)
            .trim()
            .rsplit('.')
            .next()
            .unwrap_or(written)
            .to_owned()
    };
    let (lower, upper) = (bare(lower), bare(upper));
    lower != upper
        && snapshot
            .type_named(&lower, from)
            .is_some_and(|declaration| {
                snapshot
                    .with_supertypes(&declaration)
                    .iter()
                    .any(|above| above.name.text == upper)
            })
}

/// The members of a receiver's type that are visible here.
pub(super) fn members(
    snapshot: &Snapshot,
    file: &FileView,
    receiver: &Syn,
    prefix: &str,
    ask: Ask<'_>,
    methods_only: bool,
) -> Vec<Offer> {
    let Ask {
        calling,
        expected,
        cast,
        request,
        type_arguments,
    } = ask;
    // `names.length` of an array, and nothing else an array has.
    if let Some(written) = type_of_receiver(snapshot, file, receiver)
        && written.dimensions > 0
    {
        let array = shown::jdt_type(snapshot, file, &written);
        // jdtls documents it with what the element type says of a member
        // `length` (`String.length()` for a `String[]`).
        let element = crate::feature::semantic::Type {
            dimensions: 0,
            ..written.clone()
        };
        let documentation = snapshot
            .of_type(&element, file)
            .and_then(|declaration| snapshot.member(&declaration, "length", None))
            .and_then(|member| snapshot.javadoc_summary_of(&member));
        return vec![Offer {
            name: "length".to_owned(),
            rank: "0length".to_owned(),
            kind: OfferKind::Field,
            shown: Shown {
                kind: Some(ItemKind::Field),
                description: Some("int".to_owned()),
                detail: Some(format!("{array}.length : int")),
                documentation,
                ..Shown::default()
            },
            ..Offer::default()
        }];
    }
    let is_value = names_a_value(snapshot, file, receiver);
    // A type's own name as a receiver offers what one asks of the type:
    // its constants and its static members.
    let as_a_type = snapshot
        .type_named(receiver.text.trim(), file)
        .filter(|_| !is_value);
    if let Some(declaration) = as_a_type {
        let mut offers = visible(
            snapshot,
            file,
            &declaration,
            Wanted::Static,
            None,
            false,
            Ask {
                calling,
                expected,
                cast,
                request: None,
                type_arguments,
            },
        );
        // `Registry.INSTANCE`: the static field a Kotlin `object` is
        // compiled to, which Java reads it through.
        if crate::interop::is_singleton_field_owner(file.language, declaration.file.language)
            && declaration.node.first("object").is_some()
            && !calling
        {
            let simple = declaration.name.text.clone();
            offers.push(Offer {
                name: "INSTANCE".to_owned(),
                rank: "2INSTANCE".to_owned(),
                kind: OfferKind::Field,
                member: true,
                declarations: vec![Proposed {
                    relevance: relevance::NON_INHERITED,
                    ..Proposed::default()
                }],
                shown: Shown {
                    kind: Some(ItemKind::Field),
                    detail: Some(format!("{simple}.INSTANCE : {simple}")),
                    description: Some(simple),
                    ..Shown::default()
                },
                ..Offer::default()
            });
        }
        // Its member types (`Order.OrderBuilder`), after its members.
        if features(file.language).offers_jdt_completion_extras() && !calling {
            let body = declaration.node.children.iter().find(|child| {
                matches!(
                    child.kind.as_str(),
                    "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
                )
            });
            let nested = body
                .into_iter()
                .flat_map(|body| body.children.iter())
                .filter(|member| is_type_declaration(member));
            for member in nested {
                let Some(named) = member.child("name") else {
                    continue;
                };
                if !reachable(snapshot, file, &declaration, member) {
                    continue;
                }
                offers.push(Offer {
                    name: named.text.clone(),
                    rank: format!("2{}", named.text),
                    kind: OfferKind::Type,
                    qualified: Some(snapshot.qualified_type_name(declaration.file, member)),
                    member: true,
                    ..Offer::default()
                });
            }
        }
        // `Suit.class`: a class literal, after the members; jdtls offers it
        // as well where arguments follow (`Validate.|(ok)`), not after type
        // arguments (`Validate.<T>|`).
        if features(file.language).offers_jdt_completion_extras() && type_arguments.is_empty() {
            let literal = format!(
                "Class<{}>",
                snapshot.qualified_type_name(declaration.file, declaration.node)
            );
            offers.push(Offer {
                name: "class".to_owned(),
                rank: "9class".to_owned(),
                // A field of the type, as JDT lists it, among the others.
                kind: OfferKind::Field,
                member: true,
                // Ranked as the type's own fields are, by its name.
                declarations: vec![Proposed {
                    relevance: relevance::NON_INHERITED,
                    ..Proposed::default()
                }],
                shown: Shown {
                    kind: Some(ItemKind::Field),
                    detail: Some(format!("class : {literal}")),
                    description: Some(literal),
                    ..Shown::default()
                },
                ..Offer::default()
            });
        }
        return offers;
    }
    // `UtilKt.`: Java reaches the top-level declarations of a Kotlin file
    // through the class the file is compiled to.
    if !is_value
        && let Some(facade) = snapshot.facade_file(receiver, file)
        && crate::interop::calls_property_accessors(file.language, facade.language)
    {
        let name = Syn {
            kind: "identifier".to_owned(),
            field: None,
            text: receiver
                .text
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .trim()
                .to_owned(),
            start: receiver.start,
            end: receiver.end,
            children: Vec::new(),
        };
        let owner = Found {
            file: facade,
            node: &facade.tree,
            name: &name,
            bindings: Bindings::new(),
        };
        return visible(
            snapshot,
            file,
            &owner,
            Wanted::Static,
            None,
            false,
            Ask {
                calling,
                expected,
                cast,
                request: None,
                type_arguments,
            },
        );
    }
    // `Registry.INSTANCE.` and `Circle.Companion.`: Java reaches a Kotlin
    // object, or the companion of a class, through the static field it is
    // compiled to. What follows the dot is what the singleton holds.
    if crate::interop::reads_singleton_fields(file.language)
        && let Some(singleton) = snapshot.kotlin_singleton(receiver, file)
    {
        return visible(
            snapshot,
            file,
            &singleton,
            Wanted::Instance,
            Some(receiver.start),
            false,
            Ask {
                calling: methods_only,
                expected,
                cast,
                request,
                type_arguments,
            },
        );
    }
    // A package as a receiver offers the types it holds.
    if !is_value && is_package(snapshot, receiver.text.trim()) {
        let package = receiver.text.trim();
        let mut offers = types_in_package(snapshot, package, prefix);
        // Its packages begun (`java.util|`), each written whole over the
        // receiver, ranked as JDT ranks a package: the one named exactly
        // first.
        if features(file.language).offers_jdt_completion_extras() && !prefix.is_empty() {
            let dotted = format!("{package}.{prefix}");
            offers.extend(packages(snapshot, &dotted).into_iter().map(|mut offer| {
                offer.relevance = Some(
                    relevance::BASE
                        + relevance::CASE
                        + relevance::NON_INHERITED
                        + if offer.name == dotted {
                            relevance::EXACT_NAME
                        } else {
                            0
                        },
                );
                offer.shown = Shown {
                    replaces: Some(receiver.start),
                    ..shown::package(&offer.name)
                };
                offer
            }));
        }
        return offers;
    }
    let Some(written) = type_of_receiver(snapshot, file, receiver) else {
        return Vec::new();
    };
    if features(file.language).offers_jdt_completion_extras()
        && let Some(offers) =
            members_of_unimported(snapshot, file, receiver, &written, methods_only, ask)
    {
        return offers;
    }
    let declaration = snapshot
        .of_type(&written, file)
        .or_else(|| bound_of(snapshot, file, receiver, &written));
    let raw = features(file.language).offers_jdt_completion_extras()
        && declaration
            .as_ref()
            .is_some_and(|declaration| declaration.node.child("type_parameters").is_some())
        && names_a_raw_type(snapshot, file, receiver);
    let mut offers = declaration
        .map(|declaration| {
            visible(
                snapshot,
                file,
                &declaration,
                Wanted::Instance,
                Some(receiver.start),
                // A value's fields are offered whatever follows the name
                // (`req.t|(millis)`): jdtls reads the name alone, except in a
                // body it recovers its parse of, where `(` after the name
                // makes a call of it and only methods are offered.
                receiver.kind == "super",
                Ask {
                    calling: methods_only,
                    expected,
                    cast,
                    request,
                    type_arguments,
                },
            )
        })
        .unwrap_or_default();
    if raw {
        erase_raw_members(snapshot, file, &mut offers);
    }
    let depth = offers.len();
    for (index, name) in snapshot
        .extension_names(&written, prefix, file)
        .into_iter()
        .enumerate()
    {
        if !offers.iter().any(|offer| offer.name == name) {
            let rank =
                features(file.language).member_rank(depth + 1, index, &name, "method_declaration");
            offers.push(Offer {
                name,
                rank,
                ..Offer::default()
            });
        }
    }
    offers
}

/// Whether the receiver is written as a generic type named without its
/// arguments: a variable declared `ArrayList list`, or `new ArrayList() {}`.
pub(super) fn names_a_raw_type(snapshot: &Snapshot, file: &FileView, receiver: &Syn) -> bool {
    let written = if receiver.kind == "object_creation_expression" {
        receiver.child("type")
    } else if is_identifier(receiver) {
        snapshot
            .name_in_scope(&receiver.text, file, receiver.start)
            .filter(|declared| declared.file.uri == file.uri)
            .and_then(|declared| declared.node.child("type"))
    } else {
        None
    };
    written.is_some_and(|written| {
        matches!(
            written.kind.as_str(),
            "type_identifier" | "scoped_type_identifier"
        ) && written.text != "var"
    })
}

/// `text` with its type arguments dropped and each type variable (a
/// capital letter, with digits) written as `Object`.
pub(super) fn erased(text: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String| {
        let variable = word.chars().next().is_some_and(char::is_uppercase)
            && word
                .chars()
                .skip(1)
                .all(|character| character.is_ascii_digit());
        out.push_str(if variable { "Object" } else { word });
        word.clear();
    };
    for character in text.chars() {
        if character.is_alphanumeric() || character == '_' || character == '$' {
            if depth == 0 {
                word.push(character);
            }
            continue;
        }
        if depth == 0 {
            flush(&mut word, &mut out);
        }
        match character {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ if depth == 0 => out.push(character),
            _ => {}
        }
    }
    if depth == 0 {
        flush(&mut word, &mut out);
    }
    out
}

/// The members of a raw type as JDT writes them: those a generic type
/// declares with their type arguments dropped and their type variables as
/// `Object`.
pub(super) fn erase_raw_members(snapshot: &Snapshot, file: &FileView, offers: &mut [Offer]) {
    for offer in offers {
        for proposed in &mut offer.declarations {
            let Some(detail) = proposed.shown.detail.as_mut() else {
                continue;
            };
            let Some((owner, rest)) = detail.split_once('.') else {
                continue;
            };
            let generic = snapshot
                .type_named(owner, file)
                .is_some_and(|found| found.node.child("type_parameters").is_some());
            if !generic {
                continue;
            }
            *detail = format!("{owner}.{}", erased(rest));
            for parameter in proposed.parameters.iter_mut().flatten() {
                *parameter = erased(parameter);
            }
            if let Some(returns) = proposed.returns.as_mut() {
                *returns = erased(returns);
            }
            if let Some(description) = proposed.shown.description.as_mut() {
                *description = erased(description);
            }
        }
    }
}

/// The members of a variable whose declared type the file names without
/// importing it (`HashMap<String, String> map;` with no import): jdtls
/// offers those of each type of that name, each qualified, and choosing
/// one imports its type.
pub(super) fn members_of_unimported(
    snapshot: &Snapshot,
    file: &FileView,
    receiver: &Syn,
    written: &Type,
    methods_only: bool,
    ask: Ask<'_>,
) -> Option<Vec<Offer>> {
    let Ask {
        expected,
        cast,
        request,
        type_arguments,
        ..
    } = ask;
    if written.dimensions > 0
        || written.qualifier.is_some() && written.name.contains('.')
        || !names_a_value(snapshot, file, receiver)
        || !is_identifier(receiver)
        || snapshot.type_is_in_scope(&written.name, file)
        || snapshot
            .name_in_scope(&written.name, file, receiver.start)
            .is_some_and(|found| found.node.kind == "type_parameter")
    {
        return None;
    }
    let declared = snapshot.name_in_scope(&receiver.text, file, receiver.start)?;
    if declared.file.uri != file.uri {
        return None;
    }
    let written_type = declared.node.child("type")?;
    let (name_node, generic) = if written_type.kind == "generic_type" {
        (written_type.children.first()?, true)
    } else {
        (written_type, false)
    };
    if name_node.kind != "type_identifier" || name_node.text != written.name {
        return None;
    }
    // Every type of the name: the libraries' (not the JDK's internals) and
    // the workspace's other packages'.
    let mut qualified: Vec<String> = Vec::new();
    for file in snapshot
        .files
        .iter()
        .filter(|candidate| !(candidate.library && snapshot.libraries().is_some()))
    {
        let package = package_of(snapshot, file).unwrap_or_default();
        for (name, declaration) in types_of(file) {
            let top_level = file
                .tree
                .children
                .iter()
                .any(|child| std::ptr::eq(child, declaration));
            if name == written.name && top_level {
                qualified.push(if package.is_empty() {
                    name.to_owned()
                } else {
                    format!("{package}.{name}")
                });
            }
        }
    }
    if let Some(libraries) = snapshot.libraries() {
        for (name, packages) in libraries.types_starting_in_packages(&written.name) {
            if name != written.name {
                continue;
            }
            for package in packages {
                if !package.is_empty() && !java::is_internal_package(&package) {
                    qualified.push(format!("{package}.{name}"));
                }
            }
        }
    }
    qualified.sort();
    qualified.dedup();
    let mut offers: Vec<Offer> = Vec::new();
    let count = qualified.len();
    for (position, qualified) in qualified.into_iter().enumerate() {
        // The type read with the arguments the declaration gives it.
        let bound = Type {
            qualifier: qualified
                .rsplit_once('.')
                .map(|(package, _)| package.to_owned()),
            ..written.clone()
        };
        let Some(declaration) = snapshot
            .of_type(&bound, file)
            .or_else(|| snapshot.type_named(&qualified, file))
        else {
            continue;
        };
        let found = visible(
            snapshot,
            file,
            &declaration,
            Wanted::Instance,
            Some(receiver.start),
            false,
            Ask {
                calling: methods_only,
                expected,
                cast,
                request,
                type_arguments,
            },
        );
        for mut offer in found {
            for proposed in &mut offer.declarations {
                if let Some(detail) = proposed.shown.detail.as_mut()
                    && let Some(rest) = detail.strip_prefix(&format!("{}.", written.name))
                {
                    *detail = format!("{qualified}.{rest}");
                }
                proposed.shown.receiver_type =
                    Some((name_node.start, name_node.end, qualified.clone(), generic));
                // JDT weighs a class's members a little above an
                // interface's where the receiver's type is not imported.
                if declaration.node.kind == "class_declaration" {
                    proposed.relevance += 1;
                }
                // Of equal rank, the types are listed in the order of their
                // names.
                proposed.index += (count - position) * 100_000;
            }
            match offers.iter_mut().find(|known| known.name == offer.name) {
                Some(known) => known.declarations.extend(offer.declarations),
                None => offers.push(offer),
            }
        }
    }
    (!offers.is_empty()).then_some(offers)
}

/// The bound a type parameter is declared with: `T extends Animal` is
/// an `Animal` as far as its members go.
pub(super) fn bound_of<'a>(
    snapshot: &'a Snapshot,
    file: &'a FileView,
    receiver: &Syn,
    written: &Type,
) -> Option<Found<'a>> {
    let parameter = snapshot.name_in_scope(&written.name, file, receiver.start)?;
    if parameter.node.kind != "type_parameter" {
        return None;
    }
    let bound = parameter.node.first("type_bound")?;
    let first = bound.children.iter().find(|child| {
        matches!(
            child.kind.as_str(),
            "type_identifier" | "generic_type" | "scoped_type_identifier"
        )
    })?;
    snapshot.of_type(&type_of_node(first), file)
}

/// Whether some file of the workspace declares `name` as its package.
pub(super) fn is_package(snapshot: &Snapshot, name: &str) -> bool {
    // `java` is one, though it holds only packages.
    snapshot.package_exists(name)
}

/// The types a package declares, by name.
pub(super) fn types_in_package(snapshot: &Snapshot, package: &str, prefix: &str) -> Vec<Offer> {
    let mut names: Vec<String> = Vec::new();
    let qualify = |name: &str| format!("{package}.{name}");
    for file in &snapshot.files {
        if package_of(snapshot, file).as_deref() != Some(package) {
            continue;
        }
        for (name, _) in types_of(file) {
            if name.starts_with(prefix) && !names.contains(&name.to_owned()) {
                names.push(name.to_owned());
            }
        }
    }
    if let Some(libraries) = snapshot.libraries() {
        for name in libraries.types_in_package(package) {
            if name.starts_with(prefix) && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.sort();
    names
        .into_iter()
        .map(|name| Offer {
            rank: format!("0{name}"),
            qualified: Some(qualify(&name)),
            name,
            kind: OfferKind::Type,
            ..Offer::default()
        })
        .collect()
}

/// Whether a receiver names a variable rather than a type.
pub(super) fn names_a_value(snapshot: &Snapshot, file: &FileView, receiver: &Syn) -> bool {
    if is_dotted_name(receiver) {
        return false;
    }
    if !is_identifier(receiver) {
        return true;
    }
    snapshot
        .name_in_scope(&receiver.text, file, receiver.start)
        .is_some_and(|found| !is_type_declaration(found.node))
}

/// Whether a receiver is a type's own name (`Suit.|`), which jdtls offers
/// the postfix templates of as it does for a value.
pub(super) fn names_a_type(snapshot: &Snapshot, file: &FileView, receiver: &Syn) -> bool {
    !names_a_value(snapshot, file, receiver)
        && is_identifier(receiver)
        && snapshot.type_named(receiver.text.trim(), file).is_some()
}

/// Whether a receiver is a nested type named through its outer types
/// (`Outer.Inner.|`), not a value: every part of it is a name, the first is
/// no variable in scope, and the whole is a type.
pub(super) fn names_a_nested_type(snapshot: &Snapshot, file: &FileView, receiver: &Syn) -> bool {
    let written = receiver.text.trim();
    let Some((first, _)) = written.split_once('.') else {
        return false;
    };
    let is_name = |part: &str| {
        !part.is_empty() && part.chars().all(|letter| letter.is_alphanumeric() || letter == '_')
    };
    written.split('.').all(is_name)
        && snapshot
            .name_in_scope(first, file, receiver.start)
            .is_none_or(|found| is_type_declaration(found.node))
        && snapshot.type_named(written, file).is_some()
}

/// How a member completion ranks and filters what it offers.
#[derive(Clone, Copy, Default)]
pub(super) struct Ask<'a> {
    /// Only methods are kept: the name is followed by `(`.
    pub(super) calling: bool,
    /// The type the completed expression is expected to have.
    pub(super) expected: Option<&'a str>,
    /// The completion is the operand of a cast.
    pub(super) cast: bool,
    pub(super) request: Option<&'a Request<'a>>,
    /// The type arguments written before the name (`Collections.<String>|`):
    /// only methods with as many type parameters are offered, each typed
    /// with its argument.
    pub(super) type_arguments: &'a [Type],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Wanted {
    /// What a type's own name offers: its constants and static members.
    Static,
    /// What a value offers: what each instance has.
    Instance,
    Everything,
}

/// What a member completion is asked at.
pub(crate) struct Request<'a> {
    /// Where the name being completed begins, plus what is typed of it.
    pub cursor: Position,
    /// The types the other overloads of the call being completed in want
    /// at this argument; a member returning one ranks as the expected type.
    pub also_expected: &'a [String],
    /// The name of the parameter at this argument of the first overload
    /// that has one: a member named like it ranks higher.
    pub parameter_name: Option<&'a str>,
    /// The method whose body holds `super.|` written as a whole statement:
    /// JDT ranks the superclass's method it overrides first.
    pub overriding: Option<&'a Syn>,
}

/// Whether a method takes a parameter that carries a declaration annotation:
/// one that may sit on a parameter (JLS 9.6.4.1). An annotation whose
/// `@Target` names only type uses (`TYPE_USE`) annotates the parameter's type
/// instead (JLS 9.7.4), so it does not count. An annotation that cannot be
/// resolved counts.
pub(super) fn has_annotated_parameter(
    snapshot: &Snapshot,
    method_file: &FileView,
    method: &Syn,
) -> bool {
    crate::feature::semantic::parameters_of(method)
        .into_iter()
        .any(|parameter| {
            parameter.first("modifiers").is_some_and(|modifiers| {
                modifiers
                    .children
                    .iter()
                    .filter(|child| child.kind.ends_with("annotation"))
                    .any(|annotation| {
                        may_annotate_a_parameter(snapshot, method_file, annotation)
                    })
            })
        })
}

/// Whether an annotation written on a parameter may be declared on one: its
/// type has no `@Target`, or its `@Target` names `PARAMETER`.
fn may_annotate_a_parameter(snapshot: &Snapshot, from: &FileView, annotation: &Syn) -> bool {
    let Some(name) = annotation.child("name") else {
        return true;
    };
    let Some(declared) = snapshot.type_named(&name.text, from) else {
        return true;
    };
    let Some(target) = declared
        .node
        .first("modifiers")
        .and_then(|modifiers| {
            modifiers.children.iter().find(|child| {
                child.kind.ends_with("annotation")
                    && child
                        .child("name")
                        .is_some_and(|named| named.text.rsplit('.').next() == Some("Target"))
            })
        })
    else {
        return true;
    };
    target
        .text
        .split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .any(|word| word == "PARAMETER")
}

/// The UTF-16 offset of a position in `text`.
pub(super) fn utf16_offset(text: &str, at: Position) -> usize {
    let mut offset = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index == at.line as usize {
            return offset + (at.column as usize).min(line.encode_utf16().count());
        }
        offset += line.encode_utf16().count();
    }
    offset
}
