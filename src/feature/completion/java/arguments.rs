use super::*;

/// The type the value being written is wanted as: what the variable it
/// initializes or is assigned to is declared as.
pub(super) fn expected_type(context: &Context<'_>) -> Option<Type> {
    let is_the_value =
        |value: &&Syn| value.start == context.name.start && value.end == context.name.end;
    for node in context.path.iter().rev() {
        match node.kind.as_str() {
            "variable_declarator" => {
                // A placeholder the parser left beside the value, rather
                // than in it, is read from the text below.
                let value = node.child("value");
                if !value.is_some_and(|value| value.covers(context.name.start)) {
                    break;
                }
                value.filter(is_the_value)?;
                let declaration = context.path.iter().rev().find(|node| {
                    matches!(
                        node.kind.as_str(),
                        "local_variable_declaration" | "field_declaration"
                    )
                })?;
                return declaration
                    .child("type")
                    .map(type_of_node)
                    .filter(|written| written.name != "var");
            }
            "assignment_expression" => {
                node.child("right").filter(is_the_value)?;
                let left = node.child("left")?;
                return context.snapshot.type_of_expression(left, context.file);
            }
            "block" | "class_body" | "lambda_expression" | "argument_list" => break,
            _ => {}
        }
    }
    written_declaration(context).map(|(written, _)| written)
}

/// In the arguments of a call: the method or constructor called, then
/// the names whose type one of its parameters at this position takes.
/// Right after another name, only the call. The call is read from the text,
/// which a half-written argument list leaves to the parser to guess at.
pub(super) fn argument_offers(context: &Context<'_>) -> Option<Vec<Offer>> {
    // A name begun is offered as any name in scope is, weighed by what the
    // call's parameter takes.
    if !context.prefix.is_empty() {
        return None;
    }
    let call = open_call(context)?;
    if let Some(anonymous) = anonymous_in_parentheses(context, &call) {
        return Some(vec![anonymous]);
    }
    // The call itself, each overload, as jdtls shows what it is filling
    // in: it writes nothing.
    // The arguments written before the cursor narrow the overloads to the
    // ones they fit, as jdtls narrows them.
    let written = written_arguments(context, &call);
    let fits = |member: &Found<'_>| {
        let parameters = crate::feature::semantic::parameters(member.node, &member.bindings);
        // The cursor is an argument of the constructor: one without a
        // parameter for it is not offered.
        let declared = parameters_of(member.node);
        let takes_the_argument = !call.creates
            || declared.len() > call.index
            || declared
                .last()
                .is_some_and(|last| last.kind == "spread_parameter");
        takes_the_argument
            && parameters.len() >= written.len()
            && written
                .iter()
                .zip(&parameters)
                .all(|(argument, parameter)| {
                    let wanted = parameter
                        .written
                        .split('<')
                        .next()
                        .unwrap_or_default()
                        .trim();
                    argument.as_ref().is_none_or(|argument| {
                        wanted == argument.name || wanted == "Object" || wanted.len() == 1
                    })
                })
    };
    let overloads: Vec<(Found<'_>, Found<'_>)> = call_overloads(context, &call)
        .into_iter()
        .filter(|(_, member)| fits(member))
        .collect();
    let declarations: Vec<super::super::Proposed> = overloads
        .iter()
        // A constructor the file cannot reach is no call to offer.
        .filter(|(owner, member)| {
            !call.creates
                || super::super::reachable(context.snapshot, context.file, owner, member.node)
        })
        .enumerate()
        .map(|(index, (owner, member))| {
            let mut proposed = proposed_method(context, owner, member, index);
            if call.creates {
                proposed.shown.detail = Some(format!(
                    "{}.{}({})",
                    owner.name.text,
                    member.name.text,
                    proposed
                        .parameters
                        .as_deref()
                        .unwrap_or_default()
                        .join(", ")
                ));
                proposed.shown.description = Some("void".to_owned());
            }
            proposed.shown.insert = Some(String::new());
            proposed
        })
        .collect();
    let mut offers = vec![Offer {
        rank: call_rank(&call),
        name: call.name.clone(),
        kind: super::super::OfferKind::Method,
        declarations,
        ..Offer::default()
    }];
    offers.extend(anonymous_of_constructors(context, &call, &overloads));
    let before = text_before(context);
    let before = before.trim_end();
    if !(before.ends_with('(') || before.ends_with(',')) {
        return Some(offers);
    }
    let wanted = parameter_types(context, &call);
    // A lambda of the first overload that wants a functional interface
    // here, as jdtls offers it.
    offers.extend(
        wanted
            .iter()
            .find_map(|expected| lambda_offer(context, expected)),
    );
    offers.extend(static_factories(context, &wanted));
    offers.extend(
        in_scope(context)
            .into_iter()
            .filter(|value| !value.is_void)
            .filter(|value| {
                wanted
                    .iter()
                    .any(|expected| value.converts_to(context, expected))
            })
            .map(|value| value.offer),
    );
    Some(offers)
}

/// `new Runnable(|)`: an interface or abstract class being created, the
/// cursor right in its parentheses. jdtls offers its anonymous class
/// alone, written over the parentheses: both where they are closed, the
/// `(` where nothing follows (and `;` after), nothing before an argument.
pub(super) fn anonymous_in_parentheses(context: &Context<'_>, call: &OpenCall) -> Option<Offer> {
    if !call.creates || call.index > 0 || !context.prefix.is_empty() {
        return None;
    }
    let found = context.snapshot.type_named(&call.name, context.file)?;
    let abstract_type = matches!(found.node.kind.as_str(), "interface_declaration")
        || found.node.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|word| word == "abstract")
        });
    if !abstract_type {
        return None;
    }
    let range = anonymous_range(context, call)?;
    Some(Offer {
        name: call.name.clone(),
        rank: format!("{EXPECTED}{}", call.name),
        kind: super::super::OfferKind::Type,
        declarations: vec![anonymous_proposal(Vec::new(), &range, false)],
        ..Offer::default()
    })
}

/// `new Query(|)` of a class that is not final: besides each constructor
/// the file can call, jdtls offers an anonymous class for each constructor
/// that takes an argument and that a subclass may call, the protected ones
/// among them whoever the caller is.
pub(super) fn anonymous_of_constructors(
    context: &Context<'_>,
    call: &OpenCall,
    overloads: &[(Found<'_>, Found<'_>)],
) -> Option<Offer> {
    if !call.creates || call.index > 0 || !context.prefix.is_empty() {
        return None;
    }
    let owner = &overloads.first()?.0;
    let words = |node: &Syn| -> Vec<String> {
        node.first("modifiers")
            .map(|modifiers| {
                modifiers
                    .text
                    .split_whitespace()
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    if owner.node.kind != "class_declaration"
        || words(owner.node)
            .iter()
            .any(|word| word == "final" || word == "abstract")
    {
        return None;
    }
    let range = anonymous_range(context, call)?;
    let declarations: Vec<super::super::Proposed> = overloads
        .iter()
        .filter(|(owner, member)| {
            !parameters_of(member.node).is_empty()
                && (words(member.node).iter().any(|word| word == "protected")
                    || super::super::reachable(context.snapshot, context.file, owner, member.node))
        })
        .map(|(owner, member)| {
            let proposed = proposed_method(context, owner, member, 0);
            anonymous_proposal(proposed.parameters.unwrap_or_default(), &range, true)
        })
        .collect();
    if declarations.is_empty() {
        return None;
    }
    Some(Offer {
        name: call.name.clone(),
        rank: call_rank(call),
        kind: super::super::OfferKind::Type,
        // Not the one offer of the name the constructors are.
        constructs: true,
        declarations,
        ..Offer::default()
    })
}

/// Where the call itself stands among what is offered in its arguments: a
/// method first, a constructor after the values and the static methods
/// that fit, as jdtls ranks them.
fn call_rank(call: &OpenCall) -> String {
    if call.creates {
        format!("{METHOD}~{}", call.name)
    } else {
        format!("{EXPECTED}{}", call.name)
    }
}

/// What an anonymous class written in the parentheses replaces: from the
/// `(` to the `)` where it is closed, to the cursor where nothing follows
/// (and the `;` it adds), and nothing before another argument.
struct AnonymousRange {
    from: Option<Position>,
    to: Option<Position>,
    end: &'static str,
}

fn anonymous_range(context: &Context<'_>, call: &OpenCall) -> Option<AnonymousRange> {
    let text = &context.written.text;
    let open = offset_of(text, call.open)?;
    let at = offset_of(text, context.name.start)?;
    if !text.get(open + 1..at)?.trim().is_empty() {
        return None;
    }
    let after = &text[at..];
    let next = after.find(|character: char| !character.is_whitespace());
    let (from, to, end) =
        match next.map(|index| (index, after[index..].chars().next().unwrap_or(' '))) {
            Some((index, ')')) => (
                Some(call.open),
                Some(crate::parser::position_of(text, at + index + 1)),
                "",
            ),
            Some((_, ',')) => (None, None, ""),
            _ => (Some(call.open), None, ";"),
        };
    Some(AnonymousRange { from, to, end })
}

fn anonymous_proposal(
    parameters: Vec<String>,
    range: &AnonymousRange,
    inserts_to_cursor: bool,
) -> super::super::Proposed {
    super::super::Proposed {
        parameters: Some(parameters),
        shown: super::super::Shown {
            kind: Some(super::super::ItemKind::Class),
            description: Some("Anonymous Inner Type".to_owned()),
            insert: Some(format!("() {{\n\t${{0}}\n}}{}", range.end)),
            snippet: true,
            replaces: range.from,
            replaces_to: range.to,
            inserts_to_cursor,
            no_import: true,
            ..super::super::Shown::default()
        },
        ..super::super::Proposed::default()
    }
}

/// The arguments of `call` written whole before the cursor, each with its
/// type where it is a name in scope.
pub(super) fn written_arguments(context: &Context<'_>, call: &OpenCall) -> Vec<Option<Type>> {
    let Some((open, at)) = offset_of(&context.written.text, call.open)
        .zip(offset_of(&context.written.text, context.name.start))
    else {
        return Vec::new();
    };
    let Some(between) = context.written.text.get(open..at) else {
        return Vec::new();
    };
    let between = between.strip_prefix('(').unwrap_or(between);
    let mut pieces: Vec<String> = Vec::new();
    let mut depth = 0i32;
    let mut current = String::new();
    for character in between.chars() {
        match character {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' | '>' => depth -= 1,
            ',' if depth == 0 => {
                pieces.push(std::mem::take(&mut current));
                continue;
            }
            _ => {}
        }
        current.push(character);
    }
    // What is after the last comma is an argument only once it is written.
    if !current.trim().is_empty() {
        pieces.push(current);
    }
    pieces
        .into_iter()
        .map(|piece| {
            let piece = piece.trim();
            let is_name = !piece.is_empty()
                && piece
                    .chars()
                    .all(|character| character.is_alphanumeric() || character == '_');
            is_name
                .then(|| {
                    context
                        .snapshot
                        .name_in_scope(piece, context.file, context.name.start)
                })
                .flatten()
                .and_then(|found| context.snapshot.type_of_declaration(&found))
        })
        .collect()
}

/// A call whose argument list the placeholder is in.
pub(super) struct OpenCall {
    name: String,
    /// `new Name(…)` rather than a method's call.
    creates: bool,
    /// Which argument the placeholder is.
    index: usize,
    /// Where the `(` is.
    open: Position,
}

/// The call around the placeholder: the nearest `(` not closed before it,
/// with a name in front that is not a keyword (`if (`).
pub(super) fn open_call(context: &Context<'_>) -> Option<OpenCall> {
    let before = text_before(context);
    let characters: Vec<char> = before.chars().collect();
    let mut depth = 0usize;
    let mut index = 0;
    let mut open = None;
    let mut in_text = false;
    for at in (0..characters.len()).rev() {
        let character = characters[at];
        if character == '"' {
            in_text = !in_text;
            continue;
        }
        if in_text {
            continue;
        }
        match character {
            ')' | ']' => depth += 1,
            '(' | '[' if depth > 0 => depth -= 1,
            '(' => {
                open = Some(at);
                break;
            }
            ',' if depth == 0 => index += 1,
            ';' | '{' | '}' if depth == 0 => return None,
            _ => {}
        }
    }
    let open = open?;
    let mut end = open;
    while end > 0 && characters[end - 1].is_whitespace() {
        end -= 1;
    }
    // `new ArrayList<>(`: the type arguments are not the name.
    if end > 0 && characters[end - 1] == '>' {
        let mut depth = 0;
        while end > 0 {
            end -= 1;
            match characters[end] {
                '>' => depth += 1,
                '<' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    let mut start = end;
    while start > 0 && (characters[start - 1].is_alphanumeric() || characters[start - 1] == '_') {
        start -= 1;
    }
    let name: String = characters[start..end].iter().collect();
    if name.is_empty()
        || super::super::JAVA_KEYWORDS.contains(&name.as_str())
        || name.starts_with(char::is_numeric)
    {
        return None;
    }
    let mut qualifier_start = start;
    while qualifier_start > 0
        && (characters[qualifier_start - 1].is_alphanumeric()
            || matches!(characters[qualifier_start - 1], '_' | '.'))
    {
        qualifier_start -= 1;
    }
    let ahead: String = characters[..qualifier_start].iter().collect();
    let creates = ends_with_word(&ahead, "new");
    let line = characters[..open]
        .iter()
        .filter(|character| **character == '\n')
        .count();
    let column = characters[..open]
        .iter()
        .rev()
        .take_while(|character| **character != '\n')
        .count();
    Some(OpenCall {
        name,
        creates,
        index,
        open: Position {
            line: line as u32,
            column: column as u32,
        },
    })
}

/// The types the parameter at the placeholder's position of every
/// overload of the call takes.
pub(super) fn parameter_types(context: &Context<'_>, call: &OpenCall) -> Vec<Type> {
    let overloads: Vec<&Syn> = call_overloads(context, call)
        .into_iter()
        .map(|(_, member)| member.node)
        .collect();
    let index = call.index;
    overloads
        .into_iter()
        .filter_map(|member| {
            let parameters = parameters_of(member);
            let parameter = parameters.get(index).or_else(|| {
                parameters
                    .last()
                    .filter(|last| last.kind == "spread_parameter")
            })?;
            let mut written = parameter.child("type").map(type_of_node)?;
            if parameter.kind == "spread_parameter" && parameters.len() <= index {
                written.dimensions = written.dimensions.saturating_sub(1);
            }
            // A type parameter takes whatever it is bound to: anything.
            let generic = member
                .child("type_parameters")
                .is_some_and(|parameters| parameters.text.contains(&written.name));
            if generic || written.name.len() == 1 {
                written = Type {
                    name: "Object".to_owned(),
                    dimensions: written.dimensions,
                    ..Type::default()
                };
            }
            Some(written)
        })
        .collect()
}

/// The constructors or methods a call may be calling, each with the type
/// declaring it, nearest type first.
pub(super) fn call_overloads<'a>(
    context: &Context<'a>,
    call: &OpenCall,
) -> Vec<(Found<'a>, Found<'a>)> {
    let snapshot = context.snapshot;
    let file = context.file;
    let mut overloads: Vec<(Found<'a>, Found<'a>)> = Vec::new();
    if call.creates {
        if let Some(owner) = snapshot.type_named(&call.name, file) {
            for (member, named) in members_of(owner.node) {
                if member.kind == "constructor_declaration" {
                    let constructor = Found {
                        file: owner.file,
                        node: member,
                        name: named,
                        bindings: owner.bindings.clone(),
                    };
                    overloads.push((owner.clone(), constructor));
                }
            }
        }
    } else {
        // The invocation the parser made of it, for its receiver.
        let invocation = context.path.iter().rev().find(|node| {
            node.kind == "method_invocation"
                && node
                    .child("arguments")
                    .is_some_and(|arguments| arguments.start == call.open)
        });
        let owner = match invocation.and_then(|invocation| invocation.child("object")) {
            Some(object) => super::super::type_of_receiver(snapshot, file, object)
                .and_then(|written| snapshot.of_type(&written, file))
                .or_else(|| snapshot.type_named(object.text.trim(), file)),
            None if invocation.is_some() => snapshot.enclosing(file, context.name.start),
            None => None,
        };
        let mut owners: Vec<Found<'_>> = owner
            .map(|owner| snapshot.with_supertypes(&owner))
            .unwrap_or_default();
        // Every class is an `Object`, written or not.
        if let Some(object) = snapshot.type_named("Object", file)
            && !owners.is_empty()
            && !owners.iter().any(|owner| owner.name.text == "Object")
        {
            owners.push(object);
        }
        let mut signatures: Vec<Vec<String>> = Vec::new();
        for above in owners {
            for (member, named) in members_of(above.node) {
                if member.kind == "method_declaration" && named.text == call.name {
                    let method = Found {
                        file: above.file,
                        node: member,
                        name: named,
                        bindings: above.bindings.clone(),
                    };
                    // An override is the method it overrides: offered once.
                    let signature = snapshot.erased_parameter_types(&method);
                    if signatures.contains(&signature) {
                        continue;
                    }
                    signatures.push(signature);
                    overloads.push((above.clone(), method));
                }
            }
        }
    }
    overloads
}

pub(super) fn overridable(context: &Context<'_>) -> Vec<Offer> {
    let snapshot = context.snapshot;
    let kind = body_kind(context);
    // The body of `new Runnable() { … }` is a class of its own, above which
    // is the type created.
    let anonymous = context
        .path
        .iter()
        .rev()
        .find(|node| is_type_declaration(node) || node.kind == "class_body")
        .filter(|body| body.kind == "class_body")
        .and_then(|body| {
            context.path.iter().rev().find(|node| {
                node.kind == "object_creation_expression"
                    && node.children.iter().any(|child| child.start == body.start)
            })
        })
        .and_then(|creation| creation.child("type"))
        .and_then(|created| snapshot.type_named(&created.text, context.file));
    let owner = if anonymous.is_some() {
        None
    } else {
        snapshot.enclosing(context.file, context.name.start)
    };
    let declared: Vec<&str> = owner
        .as_ref()
        .map(|owner| {
            members_of(owner.node)
                .into_iter()
                .map(|(_, named)| named.text.as_str())
                .collect()
        })
        .unwrap_or_default();
    // What is above the type: its supertypes, those no `extends` names
    // included; for a body the parser could not read, those alone.
    let mut family: Vec<Found<'_>> = match (&owner, &anonymous) {
        (_, Some(created)) => with_implicit_supertypes(context, created),
        (Some(owner), None) => with_implicit_supertypes(context, owner)
            .into_iter()
            .skip(1)
            .collect(),
        (None, None) => {
            let root = match kind {
                "record" => Some("java.lang.Record"),
                "enum" => Some("java.lang.Enum"),
                _ => None,
            };
            root.into_iter()
                .chain(["java.lang.Object"])
                .filter_map(|name| snapshot.type_named(name, context.file))
                .collect()
        }
    };
    // An interface redeclares `Object`'s methods too.
    if kind == "interface"
        && !family.iter().any(|found| found.name.text == "Object")
        && let Some(object) = snapshot.type_named("java.lang.Object", context.file)
    {
        family.push(object);
    }
    let mut offers: Vec<Offer> = Vec::new();
    let mut signatures: Vec<(String, Vec<String>)> = Vec::new();
    for above in family {
        for (member, named) in members_of(above.node) {
            if member.kind != "method_declaration" || declared.contains(&named.text.as_str()) {
                continue;
            }
            let modifiers = member
                .children
                .iter()
                .find(|child| child.kind == "modifiers")
                .map(|modifiers| modifiers.text.as_str())
                .unwrap_or_default();
            if ["private", "static", "final"]
                .iter()
                .any(|word| modifiers.split_whitespace().any(|written| written == *word))
            {
                continue;
            }
            // Each overload its own proposal: the method written again,
            // calling the one it overrides, as jdtls writes it.
            let method = Found {
                file: above.file,
                node: member,
                name: named,
                bindings: above.bindings.clone(),
            };
            // A method overridden higher up is offered once, as the nearest
            // type declares it.
            let signature = (
                named.text.clone(),
                context.snapshot.erased_parameter_types(&method),
            );
            if signatures.contains(&signature) {
                continue;
            }
            signatures.push(signature);
            let mut proposed = overriding(context, kind, &above, &method);
            // jdtls cannot write an anonymous class's override as it writes
            // a named class's: it offers the declaration as JDT completes it.
            if anonymous.is_some() {
                proposed.shown.insert = Some(format!(
                    "public {} {}({}) {{}};",
                    proposed
                        .shown
                        .description
                        .clone()
                        .unwrap_or_else(|| "void".to_owned()),
                    named.text,
                    proposed.parameters.clone().unwrap_or_default().join(", ")
                ));
                proposed.shown.snippet = true;
            }
            // JDT ranks implementing an abstract method higher.
            let implements = modifiers.split_whitespace().any(|word| word == "abstract")
                // An interface's method with no body is abstract unwritten.
                || (above.node.kind == "interface_declaration" && member.child("body").is_none());
            match offers.iter_mut().find(|offer| offer.name == named.text) {
                Some(offer) => offer.declarations.push(proposed),
                None => offers.push(Offer {
                    relevance: implements.then_some(super::super::relevance::ABSTRACT_METHOD),
                    name: named.text.clone(),
                    // Where offers are ordered by rank, first of the methods too.
                    rank: format!(
                        "{METHOD}{}{}",
                        if implements { "!" } else { "" },
                        named.text
                    ),
                    kind: super::super::OfferKind::Method,
                    declarations: vec![proposed],
                    in_order: true,
                    ..Offer::default()
                }),
            }
        }
    }
    offers
}

/// The getters and setters the type being written lacks for its fields,
/// each written whole, as jdtls proposes them in a type's body (last of
/// all: JDT ranks them at a relevance of one).
pub(super) fn accessors(context: &Context<'_>) -> Vec<Offer> {
    let Some(owner) = context.snapshot.enclosing(context.file, context.name.start) else {
        return Vec::new();
    };
    if !matches!(
        owner.node.kind.as_str(),
        "class_declaration" | "enum_declaration"
    ) {
        return Vec::new();
    }
    let members = members_of(owner.node);
    let declared: Vec<&str> = members
        .iter()
        .filter(|(member, _)| member.kind == "method_declaration")
        .map(|(_, named)| named.text.as_str())
        .collect();
    let mut offers = Vec::new();
    for (member, named) in &members {
        if member.kind != "field_declaration" {
            continue;
        }
        let Some(written) = member.child("type").map(|written| written.text.clone()) else {
            continue;
        };
        let modifiers = member
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        let has = |word: &str| modifiers.split_whitespace().any(|written| written == word);
        let field = named.text.as_str();
        let capitalized: String = field
            .chars()
            .take(1)
            .flat_map(char::to_uppercase)
            .chain(field.chars().skip(1))
            .collect();
        let (is_static, is_final) = (has("static"), has("final"));
        let static_word = if is_static { "static " } else { "" };
        let getter = format!(
            "{}{capitalized}",
            if written == "boolean" { "is" } else { "get" }
        );
        let setter = format!("set{capitalized}");
        let mut proposals = vec![(
            getter.clone(),
            Vec::new(),
            written.clone(),
            format!("public {static_word}{written} {getter}() {{\n    return {field};\n}}"),
        )];
        if !is_final {
            let assigned = if is_static {
                owner.name.text.clone()
            } else {
                "this".to_owned()
            };
            proposals.push((
                setter.clone(),
                vec![format!("{written} {field}")],
                "void".to_owned(),
                format!("public {static_word}void {setter}({written} {field}) {{\n    {assigned}.{field} = {field};\n}}"),
            ));
        }
        for (name, parameters, returns, text) in proposals {
            if declared.contains(&name.as_str()) {
                continue;
            }
            // jdtls describes an accessor as declared by the field's type.
            let detail = format!("{written}.{name}({}) : {returns}", parameters.join(", "));
            offers.push(Offer {
                name: name.clone(),
                rank: format!("{METHOD}{name}"),
                kind: super::super::OfferKind::Method,
                relevance: Some(1),
                declarations: vec![super::super::Proposed {
                    returns: Some(returns.clone()),
                    names: parameters.iter().map(|_| field.to_owned()).collect(),
                    parameters: Some(parameters),
                    shown: super::super::Shown {
                        kind: Some(super::super::ItemKind::Method),
                        description: Some(returns),
                        detail: Some(detail),
                        insert: Some(text),
                        // Sent unescaped, as jdtls sends it: it holds no `$`.
                        snippet: true,
                        no_import: true,
                        ..super::super::Shown::default()
                    },
                    ..super::super::Proposed::default()
                }],
                in_order: true,
                ..Offer::default()
            });
        }
    }
    offers
}

/// `method`, overridden where it is being written: `@Override`, its
/// visibility, return type and parameters, and a body calling `super`.
pub(super) fn overriding(
    context: &Context<'_>,
    kind: &str,
    owner: &Found<'_>,
    method: &Found<'_>,
) -> super::super::Proposed {
    let snapshot = context.snapshot;
    let written = snapshot.parameters_written(method);
    let mut names: Vec<String> =
        crate::feature::semantic::parameters(method.node, &method.bindings)
            .into_iter()
            .map(|parameter| parameter.name)
            .collect();
    let returns = snapshot
        .return_written(method)
        .unwrap_or_else(|| "void".to_owned());
    let says = |word: &str| {
        method.node.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|written| written == word)
        })
    };
    let visibility = ["public", "protected"].into_iter().find(|word| says(word));
    let throws = method
        .node
        .first("throws")
        .map(|throws| format!(" {}", throws.text))
        .unwrap_or_default();
    // A record's `equals`, `hashCode` and `toString` are generated final,
    // their parameters unnamed (`arg0`), as JDT reads them.
    let from_record = kind == "record" && owner.name.text == "Record";
    if from_record {
        names = (0..names.len())
            .map(|index| format!("arg{index}"))
            .collect();
    }
    let parameters: Vec<String> = if from_record {
        written
            .iter()
            .zip(&names)
            .map(|(parameter, name)| {
                let written_type = parameter
                    .rsplit_once(' ')
                    .map_or(parameter.as_str(), |(written_type, _)| written_type);
                format!("{written_type} {name}")
            })
            .collect()
    } else {
        written.clone()
    };
    let signature = format!(
        "{returns} {}({}){throws}",
        method.name.text,
        parameters.join(", ")
    );
    let insert = if kind == "interface" {
        // An interface redeclares it abstract: `@Override` only where it
        // is public, then no visibility.
        let annotation = if visibility == Some("public") {
            "@Override\n"
        } else {
            ""
        };
        format!("{annotation}{signature};")
    } else {
        let modifiers = format!(
            "{}{}",
            visibility
                .map(|word| format!("{word} "))
                .unwrap_or_default(),
            if from_record { "final " } else { "" }
        );
        let call = format!("super.{}({});", method.name.text, names.join(", "));
        let body = if returns == "void" {
            call
        } else {
            format!("return {call}")
        };
        format!("@Override\n{modifiers}{signature} {{\n    ${{0:{body}}}\n}}")
    };
    super::super::Proposed {
        returns: Some(returns.clone()),
        shown: super::super::Shown {
            kind: Some(super::super::ItemKind::Method),
            description: Some(returns.clone()),
            detail: Some(format!("Override method in '{}'", owner.name.text)),
            // Documented with the method it overrides, as jdtls resolves it.
            documentation: snapshot.javadoc_summary_of(method),
            insert: Some(insert),
            snippet: true,
            ..super::super::Shown::default()
        },
        parameters: Some(written),
        names,
        deprecated: super::super::shown::deprecated(method.node),
        ..super::super::Proposed::default()
    }
}

/// With a prefix typed, the static members of the types the file imports
/// static members of: `asList` beside `import static java.util.Arrays.sort`.
pub(super) fn statically_imported(context: &Context<'_>) -> Vec<Offer> {
    if context.prefix.is_empty() {
        return Vec::new();
    }
    static_members(context, None)
}

/// In the arguments of a call: the static methods of the types the file
/// imports members of that give a value one of the `wanted` types, each
/// with its import added, as jdtls offers them. What the file imports by
/// name already is not offered again.
pub(super) fn static_factories(context: &Context<'_>, wanted: &[Type]) -> Vec<Offer> {
    static_members(context, Some(wanted))
}

fn static_members(context: &Context<'_>, wanted: Option<&[Type]>) -> Vec<Offer> {
    let mut offers: Vec<Offer> = Vec::new();
    // The static members of a type, named once.
    let mut offered: Vec<(String, String)> = Vec::new();
    for import in imports(context.file)
        .into_iter()
        .filter(|import| import.is_static)
    {
        let owner = if import.wildcard {
            import.name.clone()
        } else {
            import.qualifier().to_owned()
        };
        let Some(declaration) = context.snapshot.type_named(&owner, context.file) else {
            continue;
        };
        let qualified = context
            .snapshot
            .qualified_type_name(declaration.file, declaration.node);
        for (member, named, owner) in own_members(context, &declaration, Wanted::Static) {
            if offered
                .iter()
                .any(|(name, of)| *name == named.text && *of == qualified)
            {
                continue;
            }
            offered.push((named.text.clone(), qualified.clone()));
            let group = if member.kind == "method_declaration" {
                METHOD
            } else {
                FIELD
            };
            let found = Found {
                file: owner.file,
                node: member,
                name: named,
                bindings: owner.bindings.clone(),
            };
            let covered = imports(context.file).into_iter().any(|import| {
                import.is_static
                    && if wanted.is_some() {
                        // By name or on demand, of this very type.
                        (import.wildcard && import.name == qualified)
                            || (!import.wildcard
                                && import.last_segment() == named.text
                                && import.qualifier() == qualified)
                    } else {
                        import.wildcard || import.last_segment() == named.text
                    }
            });
            let mut offer = member_offer(context, &owner, &found, group);
            if wanted.is_none() {
                offer.relevance =
                    Some(super::super::relevance::BASE + super::super::relevance::spelling(
                        &named.text,
                        context.prefix,
                    ));
            }
            if let Some(wanted) = wanted {
                if covered {
                    continue;
                }
                // A method must give what an overload takes here; jdtls
                // keeps every static field of such a type.
                if found.node.kind == "method_declaration" {
                    let members = members_of(owner.node);
                    offer.declarations.retain(|proposed| {
                        members
                            .get(proposed.index)
                            .is_some_and(|(overload, other)| {
                                let overload = Found {
                                    file: owner.file,
                                    node: overload,
                                    name: other,
                                    bindings: owner.bindings.clone(),
                                };
                                context
                                    .snapshot
                                    .type_of_declaration(&overload)
                                    .filter(|given| given.name != "void")
                                    .is_some_and(|given| {
                                        wanted.iter().any(|expected| {
                                            assignable_in(context, owner.file, &given, expected)
                                        })
                                    })
                            })
                    });
                    if offer.declarations.is_empty() {
                        continue;
                    }
                }
            }
            // Named as jdtls names a member of a type the file imports
            // members of: qualified, its import added unless one covers it.
            for proposed in &mut offer.declarations {
                if let Some(detail) = &proposed.shown.detail {
                    proposed.shown.detail =
                        Some(format!("{qualified}{}", &detail[owner.name.text.len()..]));
                }
                if !covered {
                    proposed.shown.import =
                        Some(format!("import static {qualified}.{};\n", named.text));
                }
            }
            offers.push(offer);
        }
    }
    offers
}

/// In an `import`: the packages and types below the dotted name written so
/// far, or the static members of the type a static import names. What the
/// file imports already is not offered again.
pub(super) fn import_offers(context: &Context<'_>) -> Vec<Offer> {
    let Some(declaration) = enclosing_kind(&context.path, "import_declaration") else {
        return Vec::new();
    };
    let written = declaration.text.trim_start_matches("import").trim_start();
    let is_static = written.starts_with("static");
    let qualifier = context
        .dotted
        .and_then(|dotted| dotted.rsplit_once('.'))
        .map(|(qualifier, _)| qualifier.to_owned())
        .unwrap_or_default();
    let snapshot = context.snapshot;
    let mut offers = Vec::new();
    if qualifier.is_empty() {
        return super::super::packages(snapshot, context.prefix);
    }
    if let Some(owner) = snapshot
        .type_named(&qualifier, context.file)
        .filter(|found| found.file.uri != context.file.uri)
    {
        if is_static {
            // The line after the cursor decides whether the import is closed.
            let closed = text_after(context).trim_start().starts_with(';');
            for (member, named, declaring) in own_members(context, &owner, Wanted::Static) {
                // What a type inherits is not what it declares to import.
                if declaring.node.start != owner.node.start || declaring.file.uri != owner.file.uri
                {
                    continue;
                }
                let is_method = member.kind == "method_declaration";
                let found = Found {
                    file: declaring.file,
                    node: member,
                    name: named,
                    bindings: declaring.bindings.clone(),
                };
                let mut offer = member_offer(
                    context,
                    &declaring,
                    &found,
                    if is_method { METHOD } else { FIELD },
                );
                for proposed in &mut offer.declarations {
                    // A static import names a member, not a call: the name
                    // and the types its parameters have.
                    if let Some(parameters) = proposed.parameters.as_mut() {
                        for parameter in parameters.iter_mut() {
                            if let Some((written, _)) = parameter.rsplit_once(' ') {
                                *parameter = written.to_owned();
                            }
                        }
                        if let Some(detail) = proposed.shown.detail.as_mut()
                            && let Some(open) = detail.find('(')
                            && let Some(close) = detail[open..].find(')')
                        {
                            detail.replace_range(
                                open..open + close + 1,
                                &format!("({})", parameters.join(", ")),
                            );
                        }
                    }
                    proposed.names.clear();
                    // jdtls documents a static import's constants, not its methods.
                    if is_method {
                        proposed.shown.documentation = None;
                    }
                    proposed.shown.snippet = false;
                    proposed.shown.insert =
                        Some(format!("{}{}", named.text, if closed { "" } else { ";" }));
                }
                offers.push(offer);
            }
            // The methods every enum has without declaring them.
            if owner.node.kind == "enum_declaration" {
                let before = offers.len();
                super::super::implicit_enum_methods(
                    snapshot,
                    &owner,
                    Wanted::Static,
                    None,
                    &mut offers,
                );
                for offer in &mut offers[before..] {
                    offer.member = false;
                    for proposed in &mut offer.declarations {
                        if let Some(parameters) = proposed.parameters.as_mut() {
                            for parameter in parameters.iter_mut() {
                                *parameter = parameter
                                    .rsplit_once(' ')
                                    .map_or(parameter.clone(), |(written, _)| written.to_owned());
                            }
                            if let Some(detail) = proposed.shown.detail.as_mut()
                                && let Some(open) = detail.find('(')
                                && let Some(close) = detail[open..].find(')')
                            {
                                detail.replace_range(
                                    open..open + close + 1,
                                    &format!("({})", parameters.join(", ")),
                                );
                            }
                        }
                        proposed.names.clear();
                        proposed.shown.snippet = false;
                        proposed.shown.insert =
                            Some(format!("{}{}", offer.name, if closed { "" } else { ";" }));
                    }
                    offer.rank = format!("{METHOD}{}", offer.name);
                }
            }
        }
        return offers;
    }
    // A package's packages after its types, as jdtls ranks them.
    offers.extend(
        super::super::packages(snapshot, &format!("{qualifier}.{}", context.prefix))
            .into_iter()
            .filter(|offer| offer.name != qualifier)
            .map(|offer| Offer {
                rank: format!("{TYPE}~{}", offer.name),
                ..offer
            }),
    );
    let imported: Vec<String> = imported_already(context);
    for name in package_types(snapshot, &qualifier) {
        if starts_with(&name, context.prefix) && !imported.contains(&name) {
            offers.push(Offer {
                rank: format!("{TYPE}{name}"),
                qualified: Some(format!("{qualifier}.{name}")),
                name,
                kind: super::super::OfferKind::Type,
                ..Offer::default()
            });
        }
    }
    offers
}

/// The simple names of the types the file as written imports by name,
/// the import being typed counted only if the cursor is not at its end.
pub(super) fn imported_already(context: &Context<'_>) -> Vec<String> {
    let line = context.name.start.line;
    imports(context.written)
        .into_iter()
        .zip(context.written.tree.all("import_declaration"))
        .filter(|(import, declaration)| {
            !import.wildcard
                && !import.is_static
                && !(declaration.start.line <= line
                    && line <= declaration.end.line
                    && context
                        .written
                        .text
                        .lines()
                        .nth(line as usize)
                        .is_some_and(|text| {
                            let rest: String = text
                                .chars()
                                .skip(
                                    context.name.start.column as usize
                                        + context.prefix.chars().count(),
                                )
                                .collect();
                            !rest.starts_with(|character: char| character.is_alphanumeric())
                        }))
        })
        .map(|(import, _)| import.last_segment().to_owned())
        .collect()
}

/// The types a package declares, in the workspace and in the libraries.
pub(super) fn package_types(snapshot: &Snapshot, package: &str) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for file in &snapshot.files {
        if package_of(snapshot, file).as_deref() != Some(package) {
            continue;
        }
        for (name, declaration) in types_of(file) {
            let top_level = file
                .tree
                .children
                .iter()
                .any(|child| std::ptr::eq(child, declaration));
            if top_level && !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
            }
        }
    }
    if let Some(libraries) = snapshot.libraries() {
        for name in libraries.types_in_package(package) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    names.sort();
    names
}

/// A package of the JDK's own implementation, not its API.
/// JDT's relevance of a type proposal before its spelling is weighed: a
/// type the file imports (`java.lang`'s too) most, one of its own package
/// less, one of the JDK's internals least.
pub(super) fn type_relevance(package: &str, own: bool, imported: bool, internal: bool) -> i32 {
    if package == "java.lang" || imported {
        44
    } else if own {
        42
    } else if internal {
        39
    } else {
        41
    }
}
