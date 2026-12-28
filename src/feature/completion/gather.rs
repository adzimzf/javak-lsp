use super::*;

/// Fills in what `proposal` shows and writes: a type from its declaration
/// ([`shown::describe_type`]), the kind of the rest from what it is, and
/// the text it inserts.
pub(super) fn describe(
    world: &Snapshot,
    file: &FileView,
    at: Position,
    proposal: &mut Proposal,
    site: &Site,
) {
    if let Some(qualified) = &proposal.qualified
        && proposal.shown.kind.is_none()
        && let Some(described) = shown::describe_type(world, file, qualified, at)
    {
        // What the offer says itself (`List<java.lang.String>` of the type
        // a place wants) stands over what the declaration says.
        let offered = std::mem::take(&mut proposal.shown);
        // A name written qualified needs no import.
        let import = if offered.replaces.is_some() || offered.no_import {
            None
        } else {
            offered.import.clone().or_else(|| described.import.clone())
        };
        proposal.shown = Shown {
            label: offered.label.or(described.label),
            detail: offered.detail.or(described.detail),
            snippet: offered.snippet,
            replaces: offered.replaces,
            import,
            insert: offered.insert.or(described.insert.clone()),
            ..described
        };
    }
    // A member of a receiver typed by a name the file does not import
    // imports the type, and writes its name over the declaration's.
    if let Some((start, end, qualified, generic)) = proposal.shown.receiver_type.take()
        && let Some(described) = shown::describe_type(world, file, &qualified, at)
    {
        let simple = qualified
            .rsplit('.')
            .next()
            .unwrap_or(&qualified)
            .to_owned();
        // A name written bare (`List l;`) comes with the type's variables.
        let parameters = world.type_named(&qualified, file).and_then(|found| {
            found
                .node
                .child("type_parameters")
                .map(|written| written.text.clone())
        });
        let text = match parameters {
            Some(parameters) if !generic => {
                format!("{simple}{}", shown::type_parameter_names(&parameters))
            }
            _ => simple,
        };
        proposal.shown.receiver_edit = Some((start, end, text));
        proposal.shown.import = described.import;
    }
    // A constructor of a type the file does not import imports it.
    if proposal.shown.kind == Some(ItemKind::Constructor)
        && proposal.shown.import.is_none()
        && proposal.shown.replaces.is_none()
        && !proposal.shown.no_import
        && let Some(qualified) = &proposal.qualified
        && let Some(described) = shown::describe_type(world, file, qualified, at)
        && described.insert.is_none()
    {
        proposal.shown.import = described.import;
    }
    if proposal.shown.kind.is_none() {
        proposal.shown.kind = Some(match proposal.kind {
            OfferKind::Field => ItemKind::Field,
            OfferKind::Keyword => ItemKind::Keyword,
            OfferKind::Local => ItemKind::Variable,
            OfferKind::Method => ItemKind::Method,
            OfferKind::Package => ItemKind::Module,
            OfferKind::Type => ItemKind::Class,
        });
    }
    proposal.shown.call_ends = site.call_ends;
    if proposal.shown.insert.is_some() {
        return;
    }
    let shown = &mut proposal.shown;
    match shown.kind {
        Some(ItemKind::Method) if proposal.label_detail.is_some() => {
            if site.bare {
                return;
            }
            let arguments: Vec<String> = proposal
                .names
                .iter()
                .enumerate()
                .map(|(index, name)| format!("${{{}:{name}}}", index + 1))
                .collect();
            // jdtls ends the call of a `void` method with `;`, wherever.
            let end = if shown.void { ";" } else { "" };
            shown.snippet = !arguments.is_empty();
            shown.insert = Some(format!("{}({}){end}", proposal.name, arguments.join(", ")));
        }
        Some(ItemKind::Keyword) if proposal.name == "new" => {
            shown.insert = Some("new ".to_owned());
        }
        _ => {}
    }
}

/// What jdtls writes in a `package` or `import` declaration: a package
/// as `(package)`, replacing the whole dotted name typed, and in an
/// import, `com.demo.*;` to go on from; a type `Name;`.
pub(super) fn in_declarations(
    offers: &mut [Offer],
    path: &[&Syn],
    text: &str,
    at: Position,
    dotted: Option<&str>,
) {
    let in_import = enclosing_kind(path, "import_declaration").is_some();
    if !in_import && enclosing_kind(path, "package_declaration").is_none() {
        return;
    }
    let dotted_start = dotted.map(|dotted| Position {
        line: at.line,
        column: at
            .column
            .saturating_sub(dotted.encode_utf16().count() as u32),
    });
    for offer in offers {
        match offer.kind {
            OfferKind::Package => {
                offer.shown = Shown {
                    insert: in_import.then(|| format!("{}.${{0:*}};", offer.name)),
                    snippet: in_import,
                    replaces: dotted_start,
                    ..shown::package(&offer.name)
                };
            }
            OfferKind::Type if in_import => {
                // An import already ended by its `;`, past a name that
                // follows the cursor, is not ended again.
                let closed = java::offset_of(text, at)
                    .and_then(|offset| text.get(offset..))
                    .is_some_and(|rest| {
                        rest.trim_start_matches(|character: char| {
                            character.is_alphanumeric() || matches!(character, '_' | '$')
                        })
                        .trim_start_matches([' ', '\t'])
                        .starts_with(';')
                    });
                offer.shown.insert =
                    Some(format!("{}{}", offer.name, if closed { "" } else { ";" }));
                offer.shown.no_import = true;
            }
            _ => {}
        }
    }
}

/// The offers at `at` and the snapshot they were read in: the file read
/// with the name being typed completed by a placeholder.
pub(super) fn gather(
    snapshot: &Snapshot,
    file: &FileView,
    at: Position,
    implied_package: Option<&str>,
) -> Option<(Snapshot, Vec<Offer>)> {
    let prefix = typed_prefix(&file.text, at);
    if in_comment_or_string(file.language, &file.text, at) {
        return None;
    }
    // `import module java.|`, which the parser does not read: jdtls offers
    // the packages there, written as an import's.
    if features(file.language).offers_jdt_completion_extras()
        && let Some(dotted) = module_import_written(&file.text, at)
    {
        let start = Position {
            line: at.line,
            column: at.column - dotted.encode_utf16().count() as u32,
        };
        let offers = packages(snapshot, &dotted)
            .into_iter()
            .map(|offer| Offer {
                shown: Shown {
                    insert: Some(format!("{}.${{0:*}};", offer.name)),
                    snippet: true,
                    replaces: Some(start),
                    ..shown::package(&offer.name)
                },
                ..offer
            })
            .collect();
        let world = snapshot.with_file(FileView {
            uri: file.uri.clone(),
            language: file.language,
            text: Arc::clone(&file.text),
            tree: Arc::clone(&file.tree),
            library: file.library,
        });
        return Some((world, offers));
    }
    let probed = probe(&file.text, at, &prefix);
    let tree = syntax(file.language).tree(&probed);
    let world = snapshot.with_file(FileView {
        uri: file.uri.clone(),
        language: file.language,
        text: Arc::new(probed),
        tree: Arc::new(tree),
        library: file.library,
    });
    let probe_file = world
        .file(&file.uri)
        .expect("the probed file is in the world");
    let name = probe_node(&probe_file.tree)?;
    let path = path_to(&probe_file.tree, name.start);
    let dotted = dotted_prefix(&path, &prefix);
    // At the start of a package's name already written (`package
    // |org.sample;`), jdtls offers nothing.
    let before_a_name = || {
        let line = file.text.lines().nth(at.line as usize).unwrap_or_default();
        prefix.is_empty()
            && line
                .chars()
                .nth(at.column as usize)
                .is_some_and(is_name_character)
    };
    if enclosing_kind(&path, "package_declaration").is_some() && before_a_name() {
        return None;
    }
    let mut offers = if enclosing_kind(&path, "package_declaration").is_some() {
        let mut offers = packages(&world, dotted.as_deref().unwrap_or(&prefix));
        let implied = implied_package
            .filter(|implied| implied.starts_with(dotted.as_deref().unwrap_or(&prefix)));
        if let Some(implied) =
            implied.filter(|implied| !offers.iter().any(|offer| offer.name == *implied))
        {
            offers.insert(
                0,
                Offer {
                    name: implied.to_owned(),
                    rank: format!("0{implied}"),
                    kind: OfferKind::Package,
                    ..Offer::default()
                },
            );
        }
        offers
    } else if features(file.language).offers_jdt_completion_extras() {
        java::contextual(&java::Context {
            snapshot: &world,
            file: probe_file,
            written: file,
            path: path.clone(),
            name,
            prefix: &prefix,
            dotted: dotted.as_deref(),
        })
    } else {
        contextual(&world, probe_file, &path, name, &prefix, dotted.as_deref())
    };
    if features(file.language).offers_jdt_completion_extras() {
        in_declarations(&mut offers, &path, &file.text, at, dotted.as_deref());
        offers.retain(|offer| {
            prefix.is_empty()
                || java::matches(offer, &prefix)
                // A package written whole over its receiver was matched
                // by its whole name.
                || (offer.kind == OfferKind::Package && offer.shown.replaces.is_some())
                || (offer.shown.kind == Some(ItemKind::Snippet)
                    && offer.shown.replaces.is_none()
                    && templates::contains(&offer.name, &prefix))
                || offer.alias.as_deref().is_some_and(|alias| java::starts_with(alias, &prefix))
                || dotted.as_deref().is_some_and(|dotted| java::starts_with(&offer.name, dotted))
        });
        // One offer per name, at the best place any of them has; types of
        // one name in different packages each.
        let mut kept: Vec<Offer> = Vec::new();
        for offer in offers {
            let same = |known: &&mut Offer| {
                known.name == offer.name
                    && known.constructs == offer.constructs
                    && (known.shown.kind == Some(ItemKind::Snippet))
                        == (offer.shown.kind == Some(ItemKind::Snippet))
                    && (known.kind == OfferKind::Package) == (offer.kind == OfferKind::Package)
                    // A receiver's field and its method of one name.
                    && !(known.member
                        && offer.member
                        && (known.kind == OfferKind::Method) != (offer.kind == OfferKind::Method))
                    && (known.qualified.is_none()
                        || offer.qualified.is_none()
                        || known.qualified == offer.qualified)
            };
            match kept.iter_mut().find(same) {
                Some(known) if offer.rank < known.rank => known.rank = offer.rank,
                Some(_) => {}
                None => kept.push(offer),
            }
        }
        drop(path);
        return Some((world, kept));
    }
    offers.retain(|offer| {
        prefix.is_empty()
            || offer.name.starts_with(&prefix)
            || dotted
                .as_deref()
                .is_some_and(|dotted| offer.name.starts_with(dotted))
    });
    offers.dedup_by(|left, right| left.name == right.name);
    drop(path);
    Some((world, offers))
}

/// What the cursor's surroundings ask for.
pub(super) fn contextual(
    snapshot: &Snapshot,
    file: &FileView,
    path: &[&Syn],
    name: &Syn,
    prefix: &str,
    dotted: Option<&str>,
) -> Vec<Offer> {
    if enclosing_kind(path, "import_declaration").is_some() {
        let mut offers = packages(snapshot, dotted.unwrap_or(prefix));
        offers.extend(types_matching_prefix(snapshot, prefix));
        return offers;
    }
    if let Some(receiver) = receiver_of(path, name) {
        return members(snapshot, file, receiver, prefix, Ask::default(), false);
    }
    if enclosing_kind(path, "switch_label").is_some() {
        return switch_constants(snapshot, file, name.start);
    }
    if let Some(pair) = enclosing_kind(path, "annotation_argument_list") {
        let _ = pair;
        return annotation_elements(snapshot, file, path);
    }
    let after_new = path
        .iter()
        .rev()
        .any(|node| node.kind == "object_creation_expression");
    if after_new {
        return types_matching_prefix(snapshot, prefix);
    }
    // Where a member starts, a name is a type or a modifier: nothing in
    // scope is read there.
    if starts_a_member(path, name) {
        let mut offers = types_matching_prefix(snapshot, prefix);
        offers.extend(keywords(file, path));
        return offers;
    }
    let mut offers = scope(snapshot, file, name.start);
    offers.extend(
        snapshot
            .function_names(prefix, file, name.start)
            .into_iter()
            .map(|name| Offer {
                rank: format!("2{name}"),
                name,
                ..Offer::default()
            }),
    );
    offers.extend(types_matching_prefix(snapshot, prefix));
    offers.extend(keywords(file, path));
    offers
}
