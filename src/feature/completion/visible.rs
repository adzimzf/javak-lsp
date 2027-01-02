use super::*;
use crate::interop;

/// The members of a type and its supertypes that this file may name,
/// nearest first and in source order.
///
/// `at` is where an instance is written for [`Wanted::Instance`]: in Java,
/// every value has `Object`'s methods, its protected ones only inside the
/// value's own type, as jdtls offers them. `calling` keeps methods
/// only.
pub(super) fn visible(
    snapshot: &Snapshot,
    from: &FileView,
    of: &Found<'_>,
    wanted: Wanted,
    at: Option<Position>,
    via_super: bool,
    ask: Ask<'_>,
) -> Vec<Offer> {
    let Ask {
        calling,
        expected,
        cast,
        request,
        type_arguments,
    } = ask;
    let mut offers: Vec<Offer> = Vec::new();
    // The names offered, each with whether it is a method: a Java field and a
    // method of one name are both offered.
    let mut seen: Vec<(String, bool)> = Vec::new();
    // The parameter types of each offer's overloads, by offer.
    let mut signatures: Vec<Vec<Vec<String>>> = Vec::new();
    // The overloads declared by a package-private class of the library, in
    // `signatures`' order: JDT names the public supertype's declaration of
    // the same method instead (`CharSequence.length()` of a `StringBuilder`).
    let mut hidden: Vec<Vec<bool>> = Vec::new();
    let java = features(from.language).offers_jdt_completion_extras() && at.is_some();
    let place = Place {
        snapshot,
        from,
        // JDT weighs the expected type of a member asked of a type's name
        // (`at` is none) as of one asked of a value.
        java: features(from.language).offers_jdt_completion_extras(),
        expected,
        cast,
        request,
    };
    let inside = |declaration: &Found<'_>| {
        at.is_some_and(|at| {
            declaration.file.uri == from.uri
                && declaration.node.start <= at
                && at <= declaration.node.end
        })
    };
    let mut request_offset: Option<usize> = None;
    let mut owners = if java {
        jdt_hierarchy(snapshot, of)
    } else {
        snapshot.with_supertypes(of)
    };
    // JLS 8.9: every enum's direct superclass is `Enum<E>`, though no
    // `extends` says so. It comes before `Object`, and its static
    // `valueOf(Class, String)` is the enum's too.
    let an_enum = features(from.language).offers_jdt_completion_extras()
        && of.node.kind == "enum_declaration";
    if an_enum
        && wanted != Wanted::Everything
        && let Some(mut base) = snapshot.type_named("java.lang.Enum", from)
    {
        base.bindings = Bindings::from([("E".to_owned(), Type::named(&of.name.text))]);
        let object = owners.iter().position(|owner| owner.name.text == "Object");
        owners.insert(object.unwrap_or(owners.len()), base);
    }
    // Every value is an `Object`, written or not.
    if java
        && !owners.iter().any(|owner| owner.name.text == "Object")
        && let Some(object) = snapshot.type_named("Object", from)
    {
        owners.push(object);
    }
    for (depth, type_of) in owners.into_iter().enumerate() {
        // A Kotlin type read from Java is what it compiles to: properties are
        // accessors or fields, and what an `object` or a companion holds is
        // static where Kotlin says so.
        let jvm = interop::calls_property_accessors(from.language, type_of.file.language);
        let singleton = jvm && jvm_view::is_object(type_of.node);
        // A Kotlin file's class holds its top-level functions and properties,
        // all static.
        let facade = type_of.node.kind == "program";
        let declared = if facade {
            jvm_view::top_level_members(type_of.node)
        } else {
            members_of(type_of.node)
        };
        let mut members: Vec<(&Syn, &Syn, bool)> = declared
            .into_iter()
            .map(|(member, named)| (member, named, false))
            .collect();
        if jvm && wanted == Wanted::Static {
            for companion in jvm_view::companions(type_of.node) {
                members.extend(
                    members_of(companion)
                        .into_iter()
                        .map(|(member, named)| (member, named, true)),
                );
            }
        }
        for (index, (member, named, in_companion)) in members.iter().enumerate() {
            let view = jvm.then(|| jvm_view::view(member, singleton, *in_companion));
            let view = view.map(|view| if facade { view.made_static() } else { view });
            if view == Some(jvm_view::View::Hidden) {
                continue;
            }
            let is_static = facade
                || member.text.contains("static")
                || member.kind == "enum_constant"
                || view.is_some_and(jvm_view::View::is_static);
            // A constructor is named as its type is, not as a member.
            if matches!(
                member.kind.as_str(),
                "constructor_declaration" | "compact_constructor_declaration"
            ) {
                continue;
            }
            // A static method of an interface is not inherited (JLS 8.4.8):
            // `String.compare` is no method, `CharSequence.compare` is. Nor
            // is one called through an instance (JLS 15.12.3).
            if (depth > 0 || wanted == Wanted::Instance)
                && is_static
                && member.kind == "method_declaration"
                && type_of.node.kind == "interface_declaration"
                && !features(type_of.file.language).inherits_static_interface_methods()
            {
                continue;
            }
            let says = |word: &str| {
                member.first("modifiers").is_some_and(|modifiers| {
                    modifiers
                        .text
                        .split_whitespace()
                        .any(|written| written == word)
                })
            };
            // A private member is not inherited (JLS 8.2): a subtype's value
            // has none of its supertypes'.
            if java && depth > 0 && says("private") {
                continue;
            }
            // `Object`'s protected methods (`clone`, `finalize`) are a
            // value's only inside its own type.
            let object_of_interface = java && type_of.name.text == "Object" && type_of.file.library;
            if object_of_interface && says("protected") && !inside(of) && !via_super {
                continue;
            }
            // `super.` cannot call what the superclass leaves abstract: its
            // abstract methods, and an interface's without a default body.
            if via_super
                && member.kind == "method_declaration"
                && (says("abstract")
                    || (type_of.node.kind == "interface_declaration"
                        && !says("default")
                        && !is_static))
            {
                continue;
            }
            // JLS 15.11: a value reaches the static fields of its type too.
            // jdtls offers a Java enum's constants on it, before a `(` too.
            let constant = an_enum && member.kind == "enum_constant";
            let offered = match wanted {
                Wanted::Static => is_static,
                Wanted::Instance => constant || member.kind != "enum_constant",
                Wanted::Everything => true,
                // A call on a value takes methods only; on a type's own name
                // jdtls offers its constants too (`Pattern.c|(…)`).
            } && (!calling
                || via_super
                || wanted == Wanted::Static
                || constant
                || member.kind == "method_declaration");
            let object_method = object_of_interface && !says("private");
            if !offered || !(object_method || reachable(snapshot, from, &type_of, member)) {
                continue;
            }
            // JDT (completionOnMessageSendName): with explicit type arguments,
            // only a method with as many type parameters is offered.
            if !type_arguments.is_empty()
                && (member.kind != "method_declaration"
                    || type_parameter_names(member).len() != type_arguments.len())
            {
                continue;
            }
            // jdtls quirk, kept for compatibility: a method with an annotated
            // parameter, declared in another source file, is left out when the
            // request's offset (UTF-16 units, as written in the request's own
            // document) falls inside the method's own range in its file.
            // Nothing else is affected; the offsets are only read for such a
            // method.
            if java
                && request.is_some()
                && member.kind == "method_declaration"
                && !type_of.file.library
                && features(type_of.file.language).offers_jdt_completion_extras()
                && type_of.file.uri != from.uri
                && has_annotated_parameter(snapshot, type_of.file, member)
            {
                let request = *request_offset.get_or_insert_with(|| {
                    utf16_offset(
                        &from.text,
                        request.map_or(member.start, |request| request.cursor),
                    )
                });
                if utf16_offset(&type_of.file.text, member.start) <= request
                    && request < utf16_offset(&type_of.file.text, member.end)
                {
                    continue;
                }
            }
            // A Kotlin property is its accessors or its field.
            if let Some(view @ (jvm_view::View::Field { .. } | jvm_view::View::Accessors { .. })) =
                view
            {
                let found = Found {
                    file: type_of.file,
                    node: member,
                    name: named,
                    bindings: type_of.bindings.clone(),
                };
                let pushed = jvm_property_offers(
                    snapshot, from, &type_of, &found, view, wanted, depth, index, &seen,
                );
                for (mut offer, callable) in pushed {
                    for proposed in &mut offer.declarations {
                        place.weigh(&type_of, member, &offer.name, callable, proposed);
                    }
                    seen.push((offer.name.clone(), callable));
                    signatures.push(vec![Vec::new()]);
                    hidden.push(vec![false]);
                    offers.push(offer);
                }
                continue;
            }
            // Each overload is offered, an override once: as the nearest
            // type declares it.
            let is_method = member.kind == "method_declaration";
            let found = Found {
                file: type_of.file,
                node: member,
                name: named,
                bindings: type_of.bindings.clone(),
            };
            let signature = if is_method {
                snapshot.erased_parameter_types_by_bound(&found)
            } else {
                Vec::new()
            };
            let hides = java
                && is_method
                && type_of.file.library
                && type_of.node.kind == "class_declaration"
                && !type_of.node.first("modifiers").is_some_and(|modifiers| {
                    modifiers
                        .text
                        .split_whitespace()
                        .any(|word| word == "public")
                })
                && package_of(snapshot, type_of.file) != package_of(snapshot, from);
            // An override or a repeat is no new offer: its text is not worth
            // building (the Javadoc of each is read from its file).
            let callable = java
                && (is_method
                    || (member.kind == "formal_parameter"
                        && type_of.node.kind == "record_declaration"));
            let known_at = seen
                .iter()
                .position(|(known, method)| *known == named.text && *method == callable);
            if let Some(at) = known_at {
                let same = |known: &Vec<String>| {
                    known.len() == signature.len()
                        && known
                            .iter()
                            .zip(&signature)
                            .all(|(left, right)| left == right || left == "?" || right == "?")
                };
                let overloaded = is_method
                    && offers[at].kind == OfferKind::Method
                    && !signatures[at].iter().any(same);
                let replaces = is_method
                    && !hides
                    && signatures[at]
                        .iter()
                        .position(same)
                        .is_some_and(|known| hidden[at][known]);
                if !overloaded && !replaces {
                    continue;
                }
            }
            // The method's type parameters bound to the explicit arguments,
            // for the label, the detail and the return type. The signature
            // above stays as declared, so overrides match as before.
            let bound = (is_method && !type_arguments.is_empty()).then(|| Found {
                file: type_of.file,
                node: member,
                name: named,
                bindings: bind_type_parameters(&type_of.bindings, member, type_arguments),
            });
            let displayed = bound.as_ref().unwrap_or(&found);
            let parameters: Option<Vec<String>> = is_method.then(|| {
                crate::feature::semantic::parameters(member, &displayed.bindings)
                    .iter()
                    .map(|parameter| features(from.language).parameter(parameter))
                    .collect()
            });
            // A record's component is offered as its accessor, `x()`.
            let accessor = java
                && member.kind == "formal_parameter"
                && type_of.node.kind == "record_declaration";
            let parameters = if accessor {
                Some(Vec::new())
            } else {
                parameters
            };
            // A Kotlin function, called from Java, takes and returns the
            // JVM types (`Double` is `double`, `Unit` is `void`).
            let on_jvm = (jvm && is_method).then(|| shown::jvm_method(snapshot, from, &type_of, displayed));
            let (parameters, (shown, names), jvm_returns) = match on_jvm {
                Some(on_jvm) => (Some(on_jvm.parameters), (on_jvm.shown, on_jvm.names), on_jvm.returns),
                None => {
                    let shown = match &parameters {
                        Some(_) if accessor => {
                            (shown::accessor(snapshot, &type_of, &found), Vec::new())
                        }
                        Some(written) => shown::method(snapshot, &type_of, displayed, written),
                        None => (shown::field(snapshot, from, &type_of, &found), Vec::new()),
                    };
                    (parameters, shown, None)
                }
            };
            let proposed = Proposed {
                names,
                shown,
                parameters,
                returns: jvm_returns.or_else(|| snapshot.return_written(displayed)).or_else(|| {
                    (!is_method)
                        .then(|| {
                            snapshot
                                .type_of_declaration(&found)
                                .map(|written| written.written())
                        })
                        .flatten()
                }),
                own: depth == 0,
                is_static: says("static")
                    || matches!(
                        member.kind.as_str(),
                        "enum_constant" | "constant_declaration"
                    ),
                deprecated: member
                    .first("modifiers")
                    .is_some_and(|modifiers| modifiers.text.contains("@Deprecated")),
                index,
                relevance: if wanted == Wanted::Instance
                    && !says("static")
                    && !matches!(
                        member.kind.as_str(),
                        "constant_declaration" | "enum_constant"
                    )
                {
                    relevance::NON_STATIC
                } else if wanted == Wanted::Static && depth == 0 {
                    // A static member the type itself declares, asked of
                    // the type (`Pattern.compile`).
                    relevance::NON_INHERITED
                } else {
                    0
                },
            };
            let mut proposed = proposed;
            place.weigh(&type_of, member, &named.text, is_method, &mut proposed);
            if let Some(at) = known_at {
                let offer: &mut Offer = &mut offers[at];
                // An override of a generic method (`setValue(String)` of
                // `setValue(V)`) is the same one.
                let same = |known: &Vec<String>| {
                    known.len() == signature.len()
                        && known
                            .iter()
                            .zip(&signature)
                            .all(|(left, right)| left == right || left == "?" || right == "?")
                };
                let overloaded = is_method
                    && offer.kind == OfferKind::Method
                    && !signatures[at].iter().any(same);
                if overloaded {
                    signatures[at].push(signature);
                    hidden[at].push(hides);
                    offer.declarations.push(proposed);
                } else if is_method
                    && !hides
                    && let Some(known) = signatures[at].iter().position(same)
                    && hidden[at][known]
                {
                    offer.declarations[known].shown = proposed.shown;
                    hidden[at][known] = false;
                }
                continue;
            }
            seen.push((named.text.clone(), callable));
            signatures.push(vec![signature]);
            hidden.push(vec![hides]);
            let rank = features(from.language).member_rank(depth, index, &named.text, &member.kind);
            offers.push(Offer {
                name: named.text.clone(),
                rank,
                kind: if is_method || accessor {
                    OfferKind::Method
                } else {
                    OfferKind::Field
                },
                declarations: vec![proposed],
                member: wanted != Wanted::Everything,
                ..Offer::default()
            });
        }
    }
    if an_enum
        && (wanted == Wanted::Instance || (wanted == Wanted::Static && !calling))
    {
        implicit_enum_methods(snapshot, of, wanted, expected, &mut offers);
    }
    offers
}

/// A type and its supertypes in the order JDT's completion visits them: a
/// type, the interfaces it lists with theirs, then its superclass. A method
/// both a superclass and an interface of the receiver declare is the
/// interface's, as the first one found stands for the rest.
pub(super) fn jdt_hierarchy<'a>(snapshot: &'a Snapshot, of: &Found<'a>) -> Vec<Found<'a>> {
    fn visit<'a>(snapshot: &'a Snapshot, found: Found<'a>, family: &mut Vec<Found<'a>>) {
        let known = family
            .iter()
            .any(|known| known.file.uri == found.file.uri && known.name.start == found.name.start);
        if known || family.len() >= 64 {
            return;
        }
        let (interfaces, classes): (Vec<_>, Vec<_>) = snapshot
            .supertypes(&found)
            .into_iter()
            .partition(|supertype| {
                matches!(
                    supertype.node.kind.as_str(),
                    "interface_declaration" | "annotation_type_declaration"
                )
            });
        family.push(found);
        for supertype in interfaces.into_iter().chain(classes) {
            visit(snapshot, supertype, family);
        }
    }
    let mut family = Vec::new();
    visit(
        snapshot,
        Found {
            file: of.file,
            node: of.node,
            name: of.name,
            bindings: of.bindings.clone(),
        },
        &mut family,
    );
    family
}

/// Whether the type `member` of `owner` returns or holds is a reference type
/// written without a type variable of its own, its type's or its method's
/// (`String`, `Class<?>`, `Object[]`; not `int`, `E`, `List<E>`, `T[]`).
pub(super) fn names_a_plain_type(owner: &Found<'_>, member: &Syn) -> bool {
    let Some(written) = member.child("type").map(|written| written.text.as_str()) else {
        return false;
    };
    if PRIMITIVES.contains(&written.trim_end_matches("[]").trim()) {
        return false;
    }
    let variables = |declared: Option<&Syn>| -> Vec<String> {
        declared
            .map(|parameters| {
                parameters
                    .all("type_parameter")
                    .filter_map(|parameter| parameter.first("type_identifier"))
                    .map(|name| name.text.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut named = variables(owner.node.child("type_parameters"));
    named.extend(variables(member.child("type_parameters")));
    !written
        .split(|character: char| {
            !(character.is_alphanumeric() || character == '_' || character == '$')
        })
        .any(|word| named.iter().any(|variable| variable == word))
}

/// The static methods every enum has without declaring them, as JDT reads
/// them from the class file: `values()` and `valueOf(String arg0)`.
pub(super) fn implicit_enum_methods(
    snapshot: &Snapshot,
    of: &Found<'_>,
    wanted: Wanted,
    expected: Option<&str>,
    offers: &mut Vec<Offer>,
) {
    let name = of.name.text.as_str();
    // jdtls names the parameter on a value, and not on the type's own name.
    let parameter = if wanted == Wanted::Instance {
        "name"
    } else {
        "arg0"
    };
    let methods = [
        (
            "valueOf",
            vec![format!("String {parameter}")],
            vec![parameter.to_owned()],
            name.to_owned(),
        ),
        ("values", Vec::new(), Vec::new(), format!("{name}[]")),
    ];
    let types = |parameters: Option<&[String]>| -> Vec<String> {
        parameters
            .unwrap_or_default()
            .iter()
            .filter_map(|parameter| parameter.rsplit_once(' '))
            .map(|(written, _)| written.to_owned())
            .collect()
    };
    for (method, written, names, returns) in methods {
        let proposed = Proposed {
            shown: Shown {
                kind: Some(ItemKind::Method),
                description: Some(returns.clone()),
                detail: Some(format!(
                    "{name}.{method}({}) : {returns}",
                    written.join(", ")
                )),
                ..Shown::default()
            },
            parameters: Some(written),
            names,
            // Of the enum itself, before what `Enum` declares.
            relevance: if expected == Some(snapshot.qualified_type_name(of.file, of.node).as_str())
                || expected == Some(returns.as_str())
            {
                relevance::EXACT_EXPECTED_TYPE
            } else if wanted == Wanted::Static {
                relevance::NON_INHERITED
            } else {
                0
            },
            returns: Some(returns),
            own: true,
            is_static: true,
            index: usize::MAX,
            ..Proposed::default()
        };
        // Beside `Enum`'s `valueOf(Class, String)`, or one the enum declares
        // (`valueOf(int)`), an overload of it.
        match offers
            .iter_mut()
            .find(|offer| offer.name == method && offer.kind == OfferKind::Method)
        {
            // A stub of a class file can declare the method itself.
            Some(offer) if offer.declarations.iter().any(|known| {
                types(known.parameters.as_deref()) == types(proposed.parameters.as_deref())
            }) => {}
            Some(offer) => offer.declarations.insert(0, proposed),
            None => offers.push(Offer {
                name: method.to_owned(),
                rank: format!("1{method}"),
                kind: OfferKind::Method,
                declarations: vec![proposed],
                member: true,
                ..Offer::default()
            }),
        }
    }
}

/// Whether `from` may name a member: a private one only inside the file
/// that declares it, a package-private one only in its package, a
/// protected one there or below it.
pub(super) fn reachable(
    snapshot: &Snapshot,
    from: &FileView,
    owner: &Found<'_>,
    member: &Syn,
) -> bool {
    let modifiers: Vec<&str> = member
        .children
        .iter()
        .filter(|child| child.kind == "modifiers")
        .flat_map(|modifiers| modifiers.text.split_whitespace())
        .collect();
    let says = |word: &str| modifiers.contains(&word);
    let same_file = owner.file.uri == from.uri;
    let same_package = package_of(snapshot, owner.file) == package_of(snapshot, from);
    if says("private") {
        return same_file;
    }
    if says("protected") {
        return same_package || inherits_from(snapshot, from, owner);
    }
    // `internal` is the module's: a library's internals are not offered.
    if says("internal") {
        return !owner.file.library;
    }
    // JLS 8.9.3: an enum constant is a public field, though none says so.
    if member.kind == "enum_constant"
        || says("public")
        || features(owner.file.language).public_by_default(owner.node)
    {
        return true;
    }
    same_package
}

/// Whether a type `from` declares extends `owner`: a protected member is
/// theirs to name.
pub(super) fn inherits_from(snapshot: &Snapshot, from: &FileView, owner: &Found<'_>) -> bool {
    types_of(from).into_iter().any(|(name, _)| {
        snapshot.type_named(name, from).is_some_and(|declared| {
            snapshot
                .with_supertypes(&declared)
                .iter()
                .skip(1)
                .any(|above| {
                    above.file.uri == owner.file.uri && above.name.start == owner.name.start
                })
        })
    })
}

/// The constants of the type a `switch` switches on.
pub(super) fn switch_constants(snapshot: &Snapshot, file: &FileView, at: Position) -> Vec<Offer> {
    let Some(declaration) = snapshot.switched_type(file, at) else {
        return Vec::new();
    };
    members_of(declaration.node)
        .iter()
        .enumerate()
        .filter(|(_, (member, _))| member.kind == "enum_constant")
        .map(|(index, (member, named))| {
            let constant = Found {
                file: declaration.file,
                node: member,
                name: named,
                bindings: Bindings::new(),
            };
            Offer {
                name: named.text.clone(),
                rank: format!("0{index:04}"),
                kind: OfferKind::Field,
                shown: shown::field(snapshot, file, &declaration, &constant),
                ..Offer::default()
            }
        })
        .collect()
}

/// The elements of the annotation being written.
pub(super) fn annotation_elements(
    snapshot: &Snapshot,
    file: &FileView,
    path: &[&Syn],
) -> Vec<Offer> {
    let Some(annotation) = path
        .iter()
        .rev()
        .find(|node| matches!(node.kind.as_str(), "annotation" | "marker_annotation"))
    else {
        return Vec::new();
    };
    let Some(name) = annotation.child("name") else {
        return Vec::new();
    };
    let Some(declaration) = snapshot.type_named(&name.text, file) else {
        return Vec::new();
    };
    // jdtls shows an element as a field of its type and writes `name = `.
    members_of(declaration.node)
        .iter()
        .enumerate()
        .map(|(index, (member, named))| {
            let element = Found {
                file: declaration.file,
                node: member,
                name: named,
                bindings: Bindings::new(),
            };
            let written = snapshot
                .return_written(&element)
                .or_else(|| member.child("type").map(|written| written.text.clone()));
            Offer {
                name: named.text.clone(),
                rank: format!("0{index:04}"),
                kind: OfferKind::Field,
                shown: Shown {
                    kind: Some(ItemKind::Field),
                    detail: written.as_ref().map(|written| {
                        format!("{}.{} : {written}", declaration.name.text, named.text)
                    }),
                    description: written,
                    insert: Some(format!("{} = ", named.text)),
                    ..Shown::default()
                },
                ..Offer::default()
            }
        })
        .collect()
}

/// Every package of the workspace, and every prefix of one, sorted.
pub(super) fn packages(snapshot: &Snapshot, prefix: &str) -> Vec<Offer> {
    let mut names: Vec<String> = Vec::new();
    for file in &snapshot.files {
        let Some(package) = package_of(snapshot, file) else {
            continue;
        };
        let segments: Vec<&str> = package.split('.').collect();
        for depth in 1..=segments.len() {
            let name = segments[..depth].join(".");
            if name.starts_with(prefix) && !names.contains(&name) {
                names.push(name);
            }
        }
    }
    if let Some(libraries) = snapshot.libraries() {
        for name in libraries.packages_starting(prefix) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.sort();
    names
        .into_iter()
        .map(|name| Offer {
            rank: format!("1{name}"),
            name,
            kind: OfferKind::Package,
            ..Offer::default()
        })
        .collect()
}

/// Every type of the workspace, by name.
pub(super) fn types_matching_prefix(snapshot: &Snapshot, prefix: &str) -> Vec<Offer> {
    let mut names: Vec<(String, String)> = Vec::new();
    for file in &snapshot.files {
        for (name, declaration) in types_of(file) {
            if name.starts_with(prefix) && !names.iter().any(|(known, _)| known == name) {
                names.push((
                    name.to_owned(),
                    snapshot.qualified_type_name(file, declaration),
                ));
            }
        }
    }
    names.sort();
    names
        .into_iter()
        .map(|(name, qualified)| Offer {
            rank: format!("5{name}"),
            name,
            kind: OfferKind::Type,
            qualified: Some(qualified),
            ..Offer::default()
        })
        .collect()
}

/// The locals, parameters and members in scope, nearest first.
pub(super) fn scope(snapshot: &Snapshot, file: &FileView, at: Position) -> Vec<Offer> {
    let mut offers = Vec::new();
    for (index, name) in snapshot.names_in_scope(file, at).into_iter().enumerate() {
        offers.push(Offer {
            name,
            rank: format!("0{index:04}"),
            kind: OfferKind::Local,
            ..Offer::default()
        });
    }
    if let Some(enclosing) = snapshot.enclosing(file, at) {
        offers.extend(visible(
            snapshot,
            file,
            &enclosing,
            Wanted::Everything,
            None,
            false,
            Ask::default(),
        ));
    }
    // An inner class reads the members of the classes around it too.
    let outer = path_to(&file.tree, at)
        .into_iter()
        .rev()
        .filter(|node| is_type_declaration(node))
        .skip(1)
        .filter_map(|node| snapshot.type_named(&node.child("name")?.text, file))
        .collect::<Vec<_>>();
    for enclosing in outer {
        offers.extend(visible(
            snapshot,
            file,
            &enclosing,
            Wanted::Everything,
            None,
            false,
            Ask::default(),
        ));
    }
    offers
}

pub(super) fn enclosing_kind<'a>(path: &[&'a Syn], kind: &str) -> Option<&'a Syn> {
    path.iter().rev().find(|node| node.kind == kind).copied()
}

/// The offers a Kotlin property makes to Java: its getter and, for a
/// `var`, its setter, or its field. Each comes with whether it is a method;
/// a name already offered is left out.
#[allow(clippy::too_many_arguments)]
fn jvm_property_offers(
    snapshot: &Snapshot,
    from: &FileView,
    owner: &Found<'_>,
    property: &Found<'_>,
    view: jvm_view::View,
    wanted: Wanted,
    depth: usize,
    index: usize,
    seen: &[(String, bool)],
) -> Vec<(Offer, bool)> {
    let Some(written) = shown::jvm_property_type(snapshot, from, property) else {
        return Vec::new();
    };
    let name = property.name.text.as_str();
    let is_static = view.is_static();
    let relevance = if wanted == Wanted::Instance && !is_static {
        relevance::NON_STATIC
    } else if wanted == Wanted::Static && depth == 0 {
        relevance::NON_INHERITED
    } else {
        0
    };
    let proposal = |shown: Shown, parameters: Option<Vec<String>>, returns: &str, names: Vec<String>| {
        Proposed {
            parameters,
            returns: Some(returns.to_owned()),
            own: depth == 0,
            is_static,
            deprecated: property
                .node
                .first("modifiers")
                .is_some_and(|modifiers| modifiers.text.contains("@Deprecated")),
            index,
            relevance,
            names,
            shown,
        }
    };
    // Each name with whether it is a method, its proposal, and the kind of
    // declaration its rank follows.
    let mut made: Vec<(String, bool, Proposed, &str)> = Vec::new();
    match view {
        jvm_view::View::Field { .. } => made.push((
            name.to_owned(),
            false,
            proposal(
                shown::jvm_field(snapshot, from, owner, property, written.clone()),
                None,
                &written,
                Vec::new(),
            ),
            "field_declaration",
        )),
        jvm_view::View::Accessors { mutable, .. } => {
            let (getter, setter) = interop::accessor_method_names(name);
            made.push((
                getter.clone(),
                true,
                proposal(
                    shown::jvm_accessor(snapshot, owner, property, &getter, &[], &written),
                    Some(Vec::new()),
                    &written,
                    Vec::new(),
                ),
                "method_declaration",
            ));
            // A data class's property also has `componentN()`.
            if let Some(place) = jvm_view::data_component(owner.node, property.node) {
                let component = format!("component{place}");
                made.push((
                    component.clone(),
                    true,
                    proposal(
                        shown::jvm_accessor(snapshot, owner, property, &component, &[], &written),
                        Some(Vec::new()),
                        &written,
                        Vec::new(),
                    ),
                    "method_declaration",
                ));
            }
            if mutable {
                let parameter = format!("{written} {name}");
                made.push((
                    setter.clone(),
                    true,
                    proposal(
                        shown::jvm_accessor(
                            snapshot,
                            owner,
                            property,
                            &setter,
                            std::slice::from_ref(&parameter),
                            "void",
                        ),
                        Some(vec![parameter]),
                        "void",
                        vec![name.to_owned()],
                    ),
                    "method_declaration",
                ));
            }
        }
        _ => {}
    }
    made.into_iter()
        .filter(|(made, callable, ..)| {
            !seen
                .iter()
                .any(|(known, method)| known == made && method == callable)
        })
        .map(|(made, callable, proposed, kind)| {
            let rank = features(from.language).member_rank(depth, index, &made, kind);
            let offer = Offer {
                name: made,
                rank,
                kind: if callable {
                    OfferKind::Method
                } else {
                    OfferKind::Field
                },
                declarations: vec![proposed],
                member: wanted != Wanted::Everything,
                ..Offer::default()
            };
            (offer, callable)
        })
        .collect()
}

/// What a member completion weighs each member against: the type the
/// place expects, and the parameter it is an argument for.
struct Place<'a> {
    snapshot: &'a Snapshot,
    from: &'a FileView,
    /// The completion is in a Java file, with jdtls' ranking.
    java: bool,
    expected: Option<&'a str>,
    cast: bool,
    request: Option<&'a Request<'a>>,
}

impl Place<'_> {
    /// Adds to `proposed`'s relevance as JDT weighs a member `name`
    /// (declared by `member` of `owner`) against the expected type: a
    /// member that returns it, a subtype of it or a primitive that widens to
    /// it ranks higher, a method that returns nothing lower.
    fn weigh(
        &self,
        owner: &Found<'_>,
        member: &Syn,
        name: &str,
        is_method: bool,
        proposed: &mut Proposed,
    ) {
        let Self {
            snapshot,
            from,
            java,
            expected,
            cast,
            request,
        } = *self;
        // JDT weighs a type that names no type variable a little more; a
        // primitive is no such type (a Kotlin `Double` is Java's `double`).
        let plain_bonus = |returns: Option<&str>| {
            if names_a_plain_type(owner, member)
                && !returns.is_some_and(|returns| PRIMITIVES.contains(&returns))
            {
                relevance::PLAIN_EXPECTED_TYPE
            } else {
                0
            }
        };
        if expected.is_some_and(|expected| proposed.returns.as_deref() == Some(expected))
            || request.is_some_and(|request| {
                request
                    .also_expected
                    .iter()
                    .any(|also| proposed.returns.as_deref() == Some(also.as_str()))
            })
        {
            proposed.relevance += relevance::EXACT_EXPECTED_TYPE;
        } else if java
            && expected == Some("Object")
            && proposed
                .returns
                .as_deref()
                .is_some_and(|returns| returns != "void")
        {
            // Everything but a void method is an `Object`.
            proposed.relevance +=
                relevance::EXPECTED_TYPE + plain_bonus(proposed.returns.as_deref());
        } else if java
            && !cast
            && let Some(expected) = expected
            && let Some(returns) = proposed.returns.as_deref()
            && below_type(snapshot, from, returns, expected)
        {
            // A subtype of what the place wants (`Node node = x.|` for a
            // `Document`).
            proposed.relevance +=
                relevance::EXPECTED_TYPE + plain_bonus(proposed.returns.as_deref());
        } else if java
            && !cast
            && let Some(expected) = expected
            && let Some(returns) = proposed.returns.as_deref()
            && widens_to(returns, expected)
        {
            // A primitive that converts to the wanted one without a cast
            // (`double d = x.hashCode()`).
            proposed.relevance += relevance::EXPECTED_TYPE;
        } else if cast
            && let Some(expected) = expected
            && let Some(returns) = proposed.returns.as_deref()
            && castable(snapshot, from, expected, returns)
        {
            proposed.relevance += relevance::EXPECTED_TYPE;
        }
        // JDT: `super.name` in a method of that name: 7 where the
        // parameter types erase alike, else 4.
        if let Some(method) = request.and_then(|request| request.overriding)
            && is_method
            && method.child("name").is_some_and(|called| called.text == name)
        {
            proposed.relevance += if erased_parameters(method) == erased_parameters(member) {
                relevance::SUPER_OVERRIDDEN
            } else {
                relevance::SUPER_SAME_NAME
            };
        }
        if let Some(parameter) = request.and_then(|request| request.parameter_name) {
            proposed.relevance += relevance::name_against_parameter(name, parameter);
        }
        // Where a value is wanted, JDT ranks a method returning none lower.
        if java && expected.is_some() && is_method && proposed.returns.as_deref() == Some("void") {
            proposed.relevance += relevance::VOID;
        }
    }
}

/// The types a method's parameters are written with, without type
/// arguments.
fn erased_parameters(method: &Syn) -> Vec<String> {
    crate::feature::semantic::parameters_of(method)
        .into_iter()
        .map(|parameter| {
            let written = parameter
                .child("type")
                .map_or("", |written| written.text.as_str());
            let mut depth = 0;
            let mut erased: String = written
                .chars()
                .filter(|character| match character {
                    '<' => {
                        depth += 1;
                        false
                    }
                    '>' => {
                        depth -= 1;
                        false
                    }
                    other => depth == 0 && !other.is_whitespace(),
                })
                .collect();
            if parameter.kind == "spread_parameter" {
                erased.push_str("[]");
            }
            erased
        })
        .collect()
}

/// Java's primitive types.
const PRIMITIVES: [&str; 8] = [
    "boolean", "byte", "char", "short", "int", "long", "float", "double",
];

/// The type parameters of a generic method, by name, in order.
fn type_parameter_names(method: &Syn) -> Vec<String> {
    method
        .child("type_parameters")
        .map(|parameters| {
            parameters
                .all("type_parameter")
                .filter_map(|parameter| parameter.first("type_identifier"))
                .map(|name| name.text.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// `bindings`, with the type parameters of `method` bound to the explicit
/// type arguments of the call, in order.
fn bind_type_parameters(
    bindings: &Bindings,
    method: &Syn,
    arguments: &[Type],
) -> Bindings {
    let mut bound = bindings.clone();
    bound.extend(
        type_parameter_names(method)
            .into_iter()
            .zip(arguments.iter().cloned()),
    );
    bound
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::language::Language;

    #[test]
    fn a_static_member_is_weighed_against_the_expected_type() {
        let text = "class T {\n static void none() {}\n static boolean yes() { return true; }\n}\n";
        let file = FileView {
            uri: tower_lsp::lsp_types::Url::parse("file:///demo/T.java").expect("a url"),
            language: Language::Java,
            text: std::sync::Arc::new(text.to_owned()),
            tree: std::sync::Arc::new(crate::parser::syntax(Language::Java).tree(text)),
            library: false,
        };
        let uri = file.uri.clone();
        let snapshot = Snapshot::new(vec![file]);
        let file = snapshot.file(&uri).expect("the file");
        let owner = snapshot.type_named("T", file).expect("T");
        let ask = Ask {
            calling: false,
            expected: Some("boolean"),
            cast: false,
            request: None,
            type_arguments: &[],
        };
        let offers = visible(&snapshot, file, &owner, Wanted::Static, None, false, ask);
        let relevance = |name: &str| {
            let offer = offers.iter().find(|offer| offer.name == name);
            offer.expect("an offer").declarations[0].relevance
        };
        assert_eq!(relevance("none"), relevance::NON_INHERITED + relevance::VOID);
        assert_eq!(
            relevance("yes"),
            relevance::NON_INHERITED + relevance::EXACT_EXPECTED_TYPE
        );
    }

    #[test]
    fn explicit_type_arguments_keep_the_generic_methods_of_their_count() {
        // JLS 15.12.2.1: type arguments name the type parameters of a generic
        // method. JDT keeps only the methods with as many type parameters,
        // and types each parameter as its argument.
        let text = "class T {\n static void plain() {}\n static <A> A one(A a) { return a; }\n static <A, B> B two(A a, B b) { return b; }\n}\n";
        let file = FileView {
            uri: tower_lsp::lsp_types::Url::parse("file:///demo/T.java").expect("a url"),
            language: Language::Java,
            text: std::sync::Arc::new(text.to_owned()),
            tree: std::sync::Arc::new(crate::parser::syntax(Language::Java).tree(text)),
            library: false,
        };
        let uri = file.uri.clone();
        let snapshot = Snapshot::new(vec![file]);
        let file = snapshot.file(&uri).expect("the file");
        let owner = snapshot.type_named("T", file).expect("T");
        let arguments = [Type::named("String")];
        let ask = Ask {
            calling: true,
            expected: None,
            cast: false,
            request: None,
            type_arguments: &arguments,
        };
        let offers = visible(&snapshot, file, &owner, Wanted::Static, None, false, ask);
        let names: Vec<&str> = offers.iter().map(|offer| offer.name.as_str()).collect();
        assert_eq!(names, ["one"]);
        let shown = &offers[0].declarations[0].shown;
        assert_eq!(shown.detail.as_deref(), Some("T.one(String a) : String"));
    }

    /// Whether the request falls inside the method `name`'s declaration in
    /// the first file, and whether that method has a parameter annotation
    /// that may sit on a parameter. The quirk leaves the method out when both
    /// hold.
    fn quirk_parts(sources: &[(&str, &str)], name: &str) -> (bool, bool) {
        let files: Vec<FileView> = sources
            .iter()
            .map(|(path, text)| FileView {
                uri: tower_lsp::lsp_types::Url::parse(&format!("file:///demo/{path}"))
                    .expect("a url"),
                language: Language::Java,
                text: std::sync::Arc::new(text.to_string()),
                tree: std::sync::Arc::new(crate::parser::syntax(Language::Java).tree(text)),
                library: false,
            })
            .collect();
        let uris: Vec<_> = files.iter().map(|file| file.uri.clone()).collect();
        let snapshot = Snapshot::new(files);
        let declared = snapshot.file(&uris[0]).expect("the declaring file");
        let from = snapshot.file(&uris[sources.len() - 1]).expect("the request file");
        let method = declared
            .tree
            .walk()
            .into_iter()
            .find(|node| {
                node.kind == "method_declaration"
                    && node.child("name").is_some_and(|named| named.text == name)
            })
            .expect("the method");
        let request = utf16_offset(&from.text, crate::parser::Position { line: 4, column: 12 });
        let within = utf16_offset(&declared.text, method.start) <= request
            && request < utf16_offset(&declared.text, method.end);
        (within, has_annotated_parameter(&snapshot, declared, method))
    }

    const CALLER: &str = "package com.demo;\n\nclass Main {\n    void run(Ops<String, Integer> ops) {\n        ops.on\n    }\n}\n";

    #[test]
    fn a_declaration_annotation_on_a_parameter_is_left_out_by_the_quirk() {
        let nullable = ("Nullable.java", "package com.demo;\n\n@interface Nullable {}\n");
        let ops = "package com.demo;\n\ninterface Ops<K, V> {\n    void one(@Nullable K key) {\n        /* filler so the declaration covers the request offset of the caller */\n    }\n}\n";
        assert_eq!(quirk_parts(&[("Ops.java", ops), nullable, ("Main.java", CALLER)], "one"), (true, true));
    }

    #[test]
    fn a_type_use_annotation_on_a_parameter_is_not_left_out_by_the_quirk() {
        let ann = ("Ann.java", "package com.demo;\n\nimport java.lang.annotation.*;\n\n@Target(ElementType.TYPE_USE)\n@interface Ann {}\n");
        let ops = "package com.demo;\n\ninterface Ops<K, V> {\n    @Ann V one(@Ann K key) {\n        /* filler so the declaration covers the request offset of the caller */\n    }\n}\n";
        assert_eq!(quirk_parts(&[("Ops.java", ops), ann, ("Main.java", CALLER)], "one"), (true, false));
    }

    #[test]
    fn an_annotation_that_may_sit_on_a_parameter_is_left_out_by_the_quirk() {
        let both = ("Both.java", "package com.demo;\n\nimport java.lang.annotation.*;\n\n@Target({ElementType.PARAMETER, ElementType.TYPE_USE})\n@interface Both {}\n");
        let ops = "package com.demo;\n\ninterface Ops<K, V> {\n    @Both V one(@Both K key) {\n        /* filler so the declaration covers the request offset of the caller */\n    }\n}\n";
        assert_eq!(quirk_parts(&[("Ops.java", ops), both, ("Main.java", CALLER)], "one"), (true, true));
    }
}
