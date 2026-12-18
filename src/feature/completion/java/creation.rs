use super::*;

/// The value of an annotation's element: what has the element's type. A
/// text is a literal or a constant, never a type's name.
pub(super) fn element_values(context: &Context<'_>) -> Vec<Offer> {
    let wanted = element_type(context);
    // A text is wanted only where the element is one `String`, not an
    // array of them (`@SuppressWarnings(value = |)`).
    let is_text = wanted
        .as_ref()
        .is_some_and(|wanted| wanted.name == "String" && wanted.dimensions == 0);
    let mut offers: Vec<Offer> = in_scope(context)
        .into_iter()
        // A value is a constant: no method is called for one.
        .filter(|value| !value.is_void && value.offer.kind != super::super::OfferKind::Method)
        .filter(|value| match &wanted {
            Some(wanted) if is_text => value.converts_to(
                context,
                &Type {
                    dimensions: 0,
                    ..wanted.clone()
                },
            ),
            _ => true,
        })
        .map(|value| value.offer)
        .collect();
    if !is_text {
        // The literals of a boolean element, first of all.
        if wanted.as_ref().is_some_and(|wanted| {
            wanted.dimensions == 0 && matches!(wanted.name.as_str(), "boolean" | "Boolean")
        }) {
            for (index, word) in ["true", "false"].into_iter().enumerate() {
                offers.push(Offer {
                    name: word.to_owned(),
                    rank: format!("{EXPECTED}{index}"),
                    kind: super::super::OfferKind::Keyword,
                    ..Offer::default()
                });
            }
        }
        // The type of a reference element (of an array's elements), first
        // of the types.
        if let Some(element) = wanted
            .as_ref()
            .map(|wanted| Type {
                dimensions: 0,
                ..wanted.clone()
            })
            .filter(|element| element.name.starts_with(char::is_uppercase))
        {
            offers.push(expected_offer(context, &element));
        }
        offers.extend(types(context));
        offers.extend(super::super::templates::plain_class(context));
    }
    offers
}

/// The type of the annotation element the placeholder is the value of.
pub(super) fn element_type(context: &Context<'_>) -> Option<Type> {
    let pair = context
        .path
        .iter()
        .rev()
        .find(|node| node.kind == "element_value_pair")?;
    let key = pair.child("key")?;
    let annotation = context
        .path
        .iter()
        .rev()
        .find(|node| node.kind == "annotation")?;
    let declaration = context
        .snapshot
        .type_named(&annotation.child("name")?.text, context.file)?;
    members_of(declaration.node)
        .into_iter()
        .find(|(_, named)| named.text == key.text)
        .and_then(|(member, _)| member.child("type"))
        .map(type_of_node)
}

/// Where only a type can be written: after `extends`, `implements` or
/// `throws`.
/// Whether the name is an annotation's (`@Deprec|`).
pub(super) fn names_an_annotation(path: &[&Syn], name: &Syn) -> bool {
    parent_of(path, name).is_some_and(|parent| {
        matches!(parent.kind.as_str(), "annotation" | "marker_annotation")
            && parent
                .child("name")
                .is_some_and(|named| named.start == name.start)
    })
}

/// The annotation types an annotation may name, ranked as types are.
pub(super) fn annotation_types(context: &Context<'_>) -> Vec<Offer> {
    let snapshot = context.snapshot;
    ranked_types(context, true)
        .into_iter()
        .filter(|offer| {
            offer
                .qualified
                .as_deref()
                .and_then(|qualified| snapshot.type_named(qualified, context.file))
                .is_some_and(|found| found.node.kind == "annotation_type_declaration")
        })
        .collect()
}

pub(super) fn wants_a_type(context: &Context<'_>) -> bool {
    let in_a_clause = context.path.iter().any(|node| {
        matches!(
            node.kind.as_str(),
            "superclass" | "super_interfaces" | "extends_interfaces" | "throws" | "type_bound"
        )
    });
    in_a_clause
        || ["extends", "implements", "throws"]
            .iter()
            .any(|word| ends_with_word(&text_before(context), word))
}

/// Whether `text` ends with the word `word`.
pub(super) fn ends_with_word(text: &str, word: &str) -> bool {
    let text = text.trim_end();
    text.ends_with(word)
        && !text[..text.len() - word.len()]
            .chars()
            .next_back()
            .is_some_and(|character| character.is_alphanumeric() || character == '_')
}

/// The text written before the name being typed, from the start of the
/// file.
pub(super) fn text_before(context: &Context<'_>) -> String {
    let text = &context.written.text;
    offset_of(text, context.name.start)
        .map(|offset| text[..offset].to_owned())
        .unwrap_or_default()
}

/// Whether the name starts a statement, where `if` or `while` may be
/// written, rather than being inside an expression.
pub(super) fn starts_a_statement(context: &Context<'_>) -> bool {
    let before = text_before(context);
    let mut before = before.trim_end();
    // A block comment before it (`/* */fo|`) is no code.
    while let Some(open) = before
        .strip_suffix("*/")
        .and_then(|inside| inside.rfind("/*"))
    {
        before = before[..open].trim_end();
    }
    before.is_empty() || before.ends_with([';', '{', '}', ':'])
}

/// Whether the name follows a local variable's type and name
/// (`String s |`), which jdtls takes for a statement begun anew.
pub(super) fn after_a_declared_name(path: &[&Syn], name: &Syn) -> bool {
    let Some(parent) = parent_of(path, name).filter(|parent| parent.kind == "ERROR") else {
        return false;
    };
    let before: Vec<&Syn> = parent
        .children
        .iter()
        .take_while(|child| child.start != name.start || child.end != name.end)
        .collect();
    matches!(
        before.as_slice(),
        [.., declared, variable]
            if variable.kind == "identifier"
                && matches!(
                    declared.kind.as_str(),
                    "type_identifier" | "integral_type" | "floating_point_type" | "boolean_type"
                        | "generic_type" | "array_type" | "scoped_type_identifier"
                )
    )
}

/// Where a member starts in a type the parser could not close: the
/// placeholder stands among the pieces of `class Name { …`.
pub(super) fn starts_a_recovered_member(path: &[&Syn], name: &Syn) -> bool {
    parent_of(path, name)
        .is_some_and(|parent| parent.kind == "ERROR" && opens_a_body(parent, name.start))
}

/// Whether a node the parser could not read holds `class Name {` (or an
/// interface's, enum's or record's) before `at`.
pub(super) fn opens_a_body(node: &Syn, at: Position) -> bool {
    let children: Vec<&Syn> = node
        .children
        .iter()
        .filter(|child| child.end <= at)
        .collect();
    children.windows(2).any(|pair| {
        matches!(
            pair[0].kind.as_str(),
            "class" | "interface" | "enum" | "record"
        ) && is_identifier(pair[1])
    }) && children.iter().any(|child| child.kind == "{")
}

pub(super) fn keywords(words: &[&str]) -> Vec<Offer> {
    words
        .iter()
        .map(|word| Offer {
            name: (*word).to_owned(),
            rank: format!("{KEYWORD}{word}"),
            kind: super::super::OfferKind::Keyword,
            ..Offer::default()
        })
        .collect()
}

/// A lambda of the functional interface the place wants, as jdtls offers
/// it before everything: `(Integer t, Long u) ->`, writing the parameters'
/// names, documented with what the interface's method says.
pub(super) fn lambda_offer(context: &Context<'_>, expected: &Type) -> Option<Offer> {
    if !context.prefix.is_empty() || expected.dimensions > 0 {
        return None;
    }
    let snapshot = context.snapshot;
    let interface = snapshot
        .of_type(expected, context.file)
        .filter(|found| found.node.kind == "interface_declaration")?;
    let abstract_methods: Vec<(&Syn, &Syn)> = members_of(interface.node)
        .into_iter()
        .filter(|(member, _)| {
            member.kind == "method_declaration"
                && member.child("body").is_none()
                && !member.first("modifiers").is_some_and(|modifiers| {
                    modifiers
                        .text
                        .split_whitespace()
                        .any(|word| matches!(word, "static" | "default" | "private"))
                })
        })
        .collect();
    let [(method, name)] = abstract_methods[..] else {
        return None;
    };
    // The interface's type arguments as written, `Object` where it is raw.
    let mut bindings = crate::feature::semantic::Bindings::new();
    for (index, variable) in crate::feature::semantic::type_parameter_names(interface.node)
        .into_iter()
        .enumerate()
    {
        let bound = expected
            .arguments
            .get(index)
            .cloned()
            .unwrap_or_else(|| Type {
                name: "Object".to_owned(),
                ..Type::default()
            });
        bindings.insert(variable, bound);
    }
    let parameters = crate::feature::semantic::parameters(method, &bindings);
    let label: Vec<String> = parameters
        .iter()
        .map(|parameter| format!("{} {}", parameter.written, parameter.name))
        .collect();
    let placeholders: Vec<String> = parameters
        .iter()
        .enumerate()
        .map(|(index, parameter)| format!("${{{}:{}}}", index + 1, parameter.name))
        .collect();
    let written = if placeholders.len() == 1 {
        placeholders[0].clone()
    } else {
        format!("({})", placeholders.join(", "))
    };
    let returns = method.child("type").map(|written| {
        crate::feature::semantic::substituted(
            crate::feature::semantic::type_of_node(written),
            &bindings,
        )
        .written()
    });
    let found = Found {
        file: interface.file,
        node: method,
        name,
        bindings: crate::feature::semantic::Bindings::new(),
    };
    Some(Offer {
        name: format!("({}) ->", label.join(", ")),
        rank: format!("{EXPECTED}("),
        kind: super::super::OfferKind::Method,
        shown: super::super::Shown {
            kind: Some(super::super::ItemKind::Method),
            description: returns,
            insert: Some(format!("{written} -> ${{0}}")),
            snippet: true,
            no_import: true,
            documentation: snapshot.javadoc_summary_of(&found),
            ..super::super::Shown::default()
        },
        ..Offer::default()
    })
}

/// The type the place wants, as jdtls offers it first: with its type
/// arguments (`List<java.lang.String>`).
pub(super) fn expected_offer(context: &Context<'_>, expected: &Type) -> Offer {
    let qualified = context
        .snapshot
        .of_type(expected, context.file)
        .filter(|found| is_type_declaration(found.node))
        .map(|found| context.snapshot.qualified_type_name(found.file, found.node));
    let with_arguments = !expected.arguments.is_empty();
    Offer {
        name: expected.name.clone(),
        rank: format!("{EXPECTED}{}", expected.name),
        kind: super::super::OfferKind::Type,
        shown: super::super::Shown {
            label: with_arguments
                .then(|| super::super::shown::jdt_type(context.snapshot, context.file, expected)),
            detail: with_arguments
                .then(|| super::super::shown::qualified(context.snapshot, context.file, expected)),
            ..super::super::Shown::default()
        },
        qualified,
        ..Offer::default()
    }
}

/// Whether the cursor is inside a type's body, rather than between the
/// declarations of the file.
pub(super) fn in_a_body(path: &[&Syn]) -> bool {
    let at = path.last().map(|node| node.start);
    path.iter().any(|node| {
        matches!(
            node.kind.as_str(),
            "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
        ) || node.kind == "ERROR" && at.is_some_and(|at| opens_a_body(node, at))
    })
}

/// Between the declarations of the file: what may come next. Before
/// anything is declared, everything a unit may start with; once a type is
/// declared, another type. With a prefix typed, any keyword but those the
/// file is past.
pub(super) fn unit_keywords(context: &Context<'_>) -> Vec<Offer> {
    let at = context.name.start;
    let tree = &context.file.tree;
    let before = |kind: &str| {
        tree.children
            .iter()
            .any(|child| child.kind == kind && child.end <= at)
    };
    let has_package = before("package_declaration");
    let has_import = before("import_declaration");
    let has_type = tree
        .children
        .iter()
        .any(|child| is_type_declaration(child) && child.end <= at);
    // Once a type is declared, or a modifier written, only a type may
    // follow; once a package or an import is, anything but a package.
    let words: Vec<&str> = if has_type || after_a_type_modifier(context) {
        TYPE_KEYWORDS.to_vec()
    } else {
        UNIT_KEYWORDS
            .iter()
            .copied()
            .filter(|word| *word != "package" || !(has_package || has_import))
            .collect()
    };
    // Where text follows the cursor at once, jdtls writes no space.
    let followed = text_after(context).starts_with(|character: char| !character.is_whitespace());
    keywords(&words)
        .into_iter()
        .map(|mut offer| {
            if !followed && SPACED_KEYWORDS.contains(&offer.name.as_str()) {
                offer.shown.insert = Some(format!("{} ", offer.name));
            }
            offer
        })
        .collect()
}

/// The text after what is typed of the name, to the end of the file.
/// Whether `after`, what follows a member's name, starts the parentheses of
/// a call with one argument written (`(1)`, `(c`), not none (`()`) or
/// several (`(1, 2)`): only then does jdtls read the member's call as the
/// expression its enclosing call's argument holds.
pub(super) fn holds_one_argument(after: &str) -> bool {
    let Some(rest) = after
        .trim_start_matches(|character: char| character.is_alphanumeric() || character == '_')
        .strip_prefix('(')
    else {
        return false;
    };
    let mut nested = 0usize;
    let mut written = false;
    for character in rest.chars() {
        match character {
            '\n' | ';' => break,
            '(' | '[' | '{' => nested += 1,
            ')' | ']' | '}' if nested == 0 => break,
            ')' | ']' | '}' => nested -= 1,
            ',' if nested == 0 => return false,
            character if !character.is_whitespace() => written = true,
            _ => {}
        }
    }
    written
}

pub(super) fn text_after<'a>(context: &'a Context<'_>) -> &'a str {
    let text = &context.written.text;
    offset_of(text, context.name.start)
        .and_then(|offset| text.get(offset + context.prefix.len()..))
        .unwrap_or_default()
}

/// Whether the placeholder is the name a declaration declares: a variable
/// is being named, and nothing that exists is wanted there.
pub(super) fn is_declared_name(path: &[&Syn], name: &Syn) -> bool {
    let Some(parent) = parent_of(path, name) else {
        return false;
    };
    let names = |node: &Syn| {
        node.child("name")
            .is_some_and(|named| named.start == name.start && named.kind == name.kind)
    };
    match parent.kind.as_str() {
        "variable_declarator" => {
            names(parent)
                && path
                    .iter()
                    .any(|node| node.kind == "local_variable_declaration")
        }
        "formal_parameter" | "catch_formal_parameter" => names(parent),
        _ => false,
    }
}

pub(super) fn parent_of<'a>(path: &[&'a Syn], name: &Syn) -> Option<&'a Syn> {
    path.iter()
        .rev()
        .find(|node| {
            node.children
                .iter()
                .any(|child| child.start == name.start && child.kind == name.kind)
        })
        .copied()
}

/// Whether the placeholder is the value of `element = value` in an
/// annotation, rather than the element's name.
pub(super) fn is_element_value(path: &[&Syn], name: &Syn) -> bool {
    path.iter().any(|node| {
        node.kind == "element_value_pair"
            && node
                .child("key")
                .is_some_and(|key| !(key.start == name.start && key.kind == name.kind))
    })
}

/// Right after `new`: a type is being created.
pub(super) fn after_new(context: &Context<'_>) -> bool {
    let line = context
        .written
        .text
        .lines()
        .nth(context.name.start.line as usize)
        .unwrap_or_default();
    let before: String = line
        .chars()
        .take(context.name.start.column as usize)
        .collect();
    let before = before.trim_end();
    before.ends_with("new")
        && !before[..before.len() - 3]
            .chars()
            .next_back()
            .is_some_and(|character| character.is_alphanumeric() || character == '_')
}

/// Whether the name is the type of a `new` expression.
pub(super) fn creates_an_object(context: &Context<'_>) -> bool {
    context.path.iter().any(|node| {
        node.kind == "object_creation_expression"
            && node
                .child("type")
                .is_some_and(|written| written.covers(context.name.start))
    })
}

/// Whether `new` is written right before `start`.
pub(super) fn written_after_new(context: &Context<'_>, start: Position) -> bool {
    let Some(offset) = offset_of(&context.written.text, start) else {
        return false;
    };
    let before = context.written.text[..offset].trim_end();
    before.ends_with("new")
        && !before[..before.len() - 3]
            .chars()
            .next_back()
            .is_some_and(|character| character.is_alphanumeric() || character == '_')
}

/// Where the qualified name the receiver is part of starts.
pub(super) fn receiver_chain_start(path: &[&Syn], receiver: &Syn) -> Position {
    path.iter()
        .filter(|node| {
            matches!(
                node.kind.as_str(),
                "scoped_type_identifier" | "scoped_identifier" | "field_access"
            )
        })
        .find(|node| node.covers(receiver.start))
        .map_or(receiver.start, |node| node.start)
}

/// What `new` offers of the types `offers` names, as jdtls does: a class's
/// constructors, each its own proposal (the default one where it declares
/// none); an interface's or abstract class's anonymous class. With no
/// prefix the types themselves stay beside them. `qualified_from` is where
/// a qualified name being written starts: the constructor writes it whole.
pub(super) fn creations(
    context: &Context<'_>,
    offers: Vec<Offer>,
    qualified_from: Option<Position>,
) -> Vec<Offer> {
    let snapshot = context.snapshot;
    let file = context.file;
    let mut created = Vec::new();
    let wanted = expected_type(context);
    let wanted_found = wanted
        .as_ref()
        .and_then(|expected| snapshot.of_type(expected, file));
    let expected = wanted_found
        .as_ref()
        .map(|found| snapshot.qualified_type_name(found.file, found.node));
    let wanted_type = wanted.as_ref().map(|_| WantedType {
        qualified: expected.clone(),
        package: wanted_found
            .as_ref()
            .and_then(|found| snapshot.package(found.file)),
    });
    // The supertypes of the type the place wants, where it is written with
    // type arguments: only what is one of them is created with `<>`.
    let parameterized = wanted
        .as_ref()
        .filter(|wanted| !wanted.arguments.is_empty() && wanted.dimensions == 0)
        .and_then(|wanted| snapshot.of_type(wanted, file));
    for offer in offers {
        let Some(found) = offer
            .qualified
            .as_deref()
            .and_then(|qualified| snapshot.type_named(qualified, file))
            .filter(|found| is_type_declaration(found.node))
        else {
            created.push(offer);
            continue;
        };
        let qualified = snapshot.qualified_type_name(found.file, found.node);
        let relevance = Some(constructor_relevance(
            context,
            &found,
            &qualified,
            wanted_type.as_ref(),
        ));
        let abstract_type = matches!(
            found.node.kind.as_str(),
            "interface_declaration" | "annotation_type_declaration"
        ) || found.node.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "abstract")
        });
        if found.node.kind == "enum_declaration" {
            created.push(offer);
            continue;
        }
        // A type the file cannot name by its simple name (another type of
        // that name is imported) is written qualified.
        let hidden = imports(context.written).into_iter().any(|import| {
            !import.wildcard
                && !import.is_static
                && import.last_segment() == found.name.text
                && import.name != qualified
        });
        let written_name = if hidden || qualified_from.is_some() {
            qualified.clone()
        } else {
            found.name.text.clone()
        };
        // A generic class is created with `<>`, where its type arguments
        // can be inferred: nothing parameterized is wanted, or it is one.
        let generic = found.node.child("type_parameters").is_some()
            && parameterized.as_ref().is_none_or(|wanted| {
                snapshot.with_supertypes(&found).iter().any(|above| {
                    above.file.uri == wanted.file.uri && above.name.start == wanted.name.start
                })
            });
        let created_name = if generic {
            format!("{written_name}<>")
        } else {
            written_name.clone()
        };
        if abstract_type {
            let package = snapshot
                .package(found.file)
                .filter(|package| !package.is_empty());
            let nested = package
                .as_deref()
                .and_then(|package| qualified.strip_prefix(&format!("{package}.")))
                .unwrap_or(&qualified)
                .to_owned();
            let end = if ends_the_statement(context) { ";" } else { "" };
            created.push(Offer {
                name: found.name.text.clone(),
                rank: format!("{EXPECTED}{}", found.name.text),
                kind: super::super::OfferKind::Type,
                constructs: true,
                relevance,
                shown: super::super::Shown {
                    kind: Some(super::super::ItemKind::Constructor),
                    label: Some(nested),
                    description: Some(super::super::ANONYMOUS_TYPE.to_owned()),
                    detail: (!context.prefix.is_empty()).then(|| qualified.clone()),
                    insert: Some(format!("{written_name}() {{\n\t${{0}}\n}}{end}")),
                    snippet: true,
                    replaces: qualified_from,
                    ..super::super::Shown::default()
                },
                qualified: offer.qualified.clone(),
                declarations: vec![super::super::Proposed {
                    parameters: Some(Vec::new()),
                    ..super::super::Proposed::default()
                }],
                ..Offer::default()
            });
        } else {
            let constructors: Vec<Found<'_>> = members_of(found.node)
                .into_iter()
                .filter(|(member, _)| member.kind == "constructor_declaration")
                .map(|(member, named)| Found {
                    file: found.file,
                    node: member,
                    name: named,
                    bindings: found.bindings.clone(),
                })
                .filter(|constructor| {
                    snapshot.library_member_accessible(constructor, context.written)
                })
                .collect();
            // A class whose constructors are all out of reach is no object
            // to create: jdtls offers none of them.
            if constructors.is_empty()
                && members_of(found.node)
                    .into_iter()
                    .any(|(member, _)| member.kind == "constructor_declaration")
            {
                continue;
            }
            let declarations: Vec<super::super::Proposed> = if constructors.is_empty() {
                vec![super::super::Proposed {
                    parameters: Some(Vec::new()),
                    shown: constructor_shown(
                        &qualified,
                        &found.name.text,
                        &[],
                        &created_name,
                        &[],
                        qualified_from,
                    ),
                    ..super::super::Proposed::default()
                }]
            } else {
                let mut constructors = constructors;
                // jdtls lists them by what their label writes.
                constructors.sort_by_cached_key(|constructor| {
                    snapshot.parameters_written(constructor).join(", ")
                });
                // jdtls documents the constructors of a type the place does
                // not want each with what the first one listed says.
                // (It looks them up by no parameters: the documentation of the
                // constructor without any, even one out of reach, else none.)
                let first_documented =
                    (expected.as_deref() != Some(qualified.as_str())).then(|| {
                        members_of(found.node)
                            .into_iter()
                            .filter(|(member, _)| member.kind == "constructor_declaration")
                            .map(|(member, named)| Found {
                                file: found.file,
                                node: member,
                                name: named,
                                bindings: found.bindings.clone(),
                            })
                            .find(|constructor| snapshot.parameters_written(constructor).is_empty())
                            .and_then(|constructor| snapshot.javadoc_summary_of(&constructor))
                    });
                constructors
                    .iter()
                    .enumerate()
                    .map(|(index, constructor)| {
                        let written = snapshot.parameters_written(constructor);
                        let names: Vec<String> = crate::feature::semantic::parameters(
                            constructor.node,
                            &constructor.bindings,
                        )
                        .into_iter()
                        .map(|parameter| parameter.name)
                        .collect();
                        let shown = super::super::Shown {
                            documentation: first_documented
                                .clone()
                                .unwrap_or_else(|| snapshot.javadoc_summary_of(constructor)),
                            ..constructor_shown(
                                &qualified,
                                &found.name.text,
                                &written,
                                &created_name,
                                &names,
                                qualified_from,
                            )
                        };
                        super::super::Proposed {
                            shown,
                            parameters: Some(written),
                            names,
                            deprecated: super::super::shown::deprecated(constructor.node),
                            index,
                            ..super::super::Proposed::default()
                        }
                    })
                    .collect()
            };
            created.push(Offer {
                name: found.name.text.clone(),
                // One the file names by its simple name before one it has
                // to qualify.
                rank: if hidden {
                    format!("{}~", offer.rank)
                } else {
                    offer.rank.clone()
                },
                kind: super::super::OfferKind::Type,
                constructs: true,
                in_order: true,
                relevance,
                qualified: offer.qualified.clone(),
                declarations,
                ..Offer::default()
            });
        }
        // A class stays offered as a type beside its constructors.
        if context.prefix.is_empty() && qualified_from.is_none() && !abstract_type {
            created.push(offer);
        }
    }
    created
}

/// What the place after `new` wants, as far as the relevance of a
/// constructor needs it.
struct WantedType {
    /// Its qualified name, where it resolves.
    qualified: Option<String>,
    /// The package of the file that declares it.
    package: Option<String>,
}

/// JDT's relevance of what `new` offers of the type `found`: the type's
/// spelling against the prefix, a little for a constructor, and, where the
/// place wants a type: 30 for that type, 20 for a subtype of it, and on top
/// of either 3 for a top-level type the file imports or declares in its
/// own package, 5 for one of the package of the wanted type. A JDK internal
/// type ranks as a public one.
fn constructor_relevance(
    context: &Context<'_>,
    found: &Found<'_>,
    qualified: &str,
    wanted: Option<&WantedType>,
) -> i32 {
    use super::super::relevance;
    /// What every type starts from after `new`, whichever its package.
    const BASE: i32 = 39;
    /// What JDT adds for a constructor over the type itself.
    const CONSTRUCTOR: i32 = 3;
    /// A type the file imports or declares in its own package.
    const UNQUALIFIED: i32 = 3;
    /// A type of the wanted type's package.
    const WANTED_PACKAGE: i32 = 5;
    let snapshot = context.snapshot;
    let name = &found.name.text;
    let package = snapshot.package(found.file).unwrap_or_default();
    let top_level = qualified == format!("{package}.{name}") || qualified == *name;
    let mut relevance = BASE + relevance::case(name, context.prefix) + CONSTRUCTOR;
    let Some(wanted) = wanted else {
        return relevance;
    };
    let bonus = match wanted.qualified.as_deref() {
        Some(expected) if expected == qualified => relevance::EXACT_EXPECTED_TYPE,
        Some(expected)
            if expected == "java.lang.Object"
                || snapshot.with_supertypes(found).iter().any(|above| {
                    snapshot.qualified_type_name(above.file, above.node) == expected
                }) =>
        {
            relevance::EXPECTED_TYPE
        }
        _ => return relevance,
    };
    let named = top_level && {
        let imported = imports(context.written).iter().any(|import| {
            !import.is_static
                && (import.name == qualified || (import.wildcard && import.name == package))
        });
        imported || snapshot.package(context.written).unwrap_or_default() == package
    };
    let nearby = if named {
        UNQUALIFIED
    } else if top_level && wanted.package.as_deref() == Some(package.as_str()) {
        WANTED_PACKAGE
    } else {
        0
    };
    relevance += bonus + nearby;
    relevance
}

/// A constructor as jdtls shows it after `new`: `Name(String text)`, its
/// qualified name as detail, the call it writes.
pub(super) fn constructor_shown(
    qualified: &str,
    name: &str,
    written: &[String],
    written_name: &str,
    names: &[String],
    replaces: Option<Position>,
) -> super::super::Shown {
    let arguments: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(index, name)| format!("${{{}:{name}}}", index + 1))
        .collect();
    super::super::Shown {
        kind: Some(super::super::ItemKind::Constructor),
        detail: Some(format!("{qualified}.{name}({})", written.join(", "))),
        insert: Some(format!("{written_name}({})", arguments.join(", "))),
        snippet: !arguments.is_empty(),
        replaces,
        ..super::super::Shown::default()
    }
}

/// Whether nothing but `;` (or the end of the line) follows the cursor,
/// in a declaration or a statement: what is written there ends it.
pub(super) fn ends_the_statement(context: &Context<'_>) -> bool {
    let line = context
        .written
        .text
        .lines()
        .nth(context.name.start.line as usize)
        .unwrap_or_default();
    let rest: String = line
        .chars()
        .skip(context.name.start.column as usize + context.prefix.chars().count())
        .collect();
    let rest = rest.trim();
    rest.is_empty() || rest == ";"
}
