//! What a Java file is offered, as jdtls offers it.
//!
//! The cursor's surroundings decide the kind of name wanted, and with it
//! what is offered and in which order:
//!
//! - between declarations of the file, keywords only, and only those that
//!   may come next: `package` before anything else, not after;
//! - where a member starts, the file's types, the modifiers and the
//!   methods of the supertypes to override;
//! - after `new`, types;
//! - in an argument, the method or constructor being called, then the
//!   names whose type its parameter takes;
//! - in a statement or an expression, the names in scope (locals, then
//!   fields, then methods), then types, then keywords. A value of a
//!   declared type puts that type first, and leaves out the variable
//!   being declared and what returns `void`.
//!
//! A type is offered by name only once a prefix is typed, except the file's
//! own: an empty prefix would otherwise offer every type of the JDK.

use super::{
    Offer, PROBE, Wanted, annotation_elements, enclosing_kind, members, receiver_of,
    starts_a_member, switch_constants,
};
use crate::feature::semantic::{
    FileView, Found, Snapshot, Type, imports, is_identifier, is_type_declaration, members_of,
    package_of, parameters_of, path_to, type_of_node, types_of,
};
use crate::parser::{Position, Syn};

/// The order offers are sorted in: each group by name.
const EXPECTED: char = '0';
const LOCAL: char = '1';
const FIELD: char = '2';
const METHOD: char = '3';
pub(super) const KEYWORD_BEFORE_TYPES: char = '4';
const TYPE: char = '5';
const PACKAGE: char = '6';
const VOID_METHOD: char = '7';
const KEYWORD: char = '9';

/// What may start a compilation unit.
const UNIT_KEYWORDS: &[&str] = &[
    "abstract",
    "class",
    "enum",
    "final",
    "import",
    "interface",
    "non-sealed",
    "package",
    "public",
    "record",
    "sealed",
];

/// What may start a type once one is declared, or once a modifier is
/// written.
const TYPE_KEYWORDS: &[&str] = &[
    "abstract",
    "class",
    "enum",
    "final",
    "interface",
    "non-sealed",
    "record",
    "sealed",
];

/// The keywords jdtls writes with a space after them; any other it writes
/// bare.
const SPACED_KEYWORDS: &[&str] = &[
    "class",
    "import",
    "interface",
    "private",
    "protected",
    "public",
    "static",
];

/// The modifiers a type declared at the top of a file may be written with.
const TYPE_MODIFIERS: &[&str] = &[
    "abstract",
    "final",
    "non-sealed",
    "public",
    "sealed",
    "strictfp",
];

/// What may start a member of a type.
const MEMBER_KEYWORDS: &[&str] = &[
    "abstract",
    "class",
    "default",
    "enum",
    "final",
    "interface",
    "native",
    "private",
    "protected",
    "public",
    "static",
    "strictfp",
    "synchronized",
    "transient",
    "volatile",
];

/// What may start a statement or an expression.
const STATEMENT_KEYWORDS: &[&str] = &[
    "assert",
    "boolean",
    "break",
    "byte",
    "char",
    "class",
    "continue",
    "do",
    "double",
    "final",
    "float",
    "for",
    "if",
    "int",
    "interface",
    "long",
    "new",
    "return",
    "short",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "try",
    "var",
    "while",
];

/// What may start an expression inside another.
const EXPRESSION_KEYWORDS: &[&str] = &[
    "boolean", "byte", "char", "double", "false", "float", "int", "long", "new", "null", "short",
    "super", "this", "true",
];

/// Primitive types and their boxes: a value of one of these is never a
/// type name, so only what converts to it is offered.
const PRIMITIVE_LIKE: &[&str] = &[
    "boolean",
    "byte",
    "char",
    "short",
    "int",
    "long",
    "float",
    "double",
    "Boolean",
    "Byte",
    "Character",
    "Short",
    "Integer",
    "Long",
    "Float",
    "Double",
];

/// The cursor's surroundings: the file read with the placeholder in it,
/// and the file as written.
pub(super) struct Context<'a> {
    pub snapshot: &'a Snapshot,
    pub file: &'a FileView,
    pub written: &'a FileView,
    pub path: Vec<&'a Syn>,
    pub name: &'a Syn,
    pub prefix: &'a str,
    pub dotted: Option<&'a str>,
}

/// The field `receiver.` begins the initializer of, as the name, the type
/// it is declared as, and where its declarator starts.
fn field_initialized_by(path: &[&Syn], receiver: &Syn) -> Option<(String, Type, Position)> {
    let at = path
        .iter()
        .rposition(|node| node.kind == "variable_declarator")?;
    let declarator = path[at];
    let field = path.get(at.checked_sub(1)?)?;
    if field.kind != "field_declaration" {
        return None;
    }
    let name = declarator.child("name")?;
    // What the declarator could not read as a value holds the receiver, or
    // the value is a call on it (`Type.(…)`).
    declarator
        .children
        .iter()
        .any(|child| {
            (child.kind == "ERROR" && child.covers(receiver.start))
                || (child.kind == "method_invocation"
                    && child
                        .child("object")
                        .is_some_and(|object| object.start == receiver.start))
        })
        .then(|| {
            field
                .child("type")
                .map(|written| (name.text.clone(), type_of_node(written), declarator.start))
        })
        .flatten()
}

/// A field whose initializer the parser could not close, read with the
/// members after it as one erroneous run in the class body (`int one =
/// Type.|` before an annotation): the name and the declared type that
/// run starts with, and where the declarator starts.
fn loose_field_initialized_by(path: &[&Syn], receiver: &Syn) -> Option<(String, Type, Position)> {
    let at = path.iter().rposition(|node| node.kind == "ERROR")?;
    if path.get(at.checked_sub(1)?)?.kind != "class_body" {
        return None;
    }
    let run = &path[at].children;
    let index = run.iter().position(|child| child.covers(receiver.start))?;
    if run.get(index.checked_sub(1)?)?.kind != "=" {
        return None;
    }
    let name = run.get(index.checked_sub(2)?)?;
    let declared = run.get(index.checked_sub(3)?)?;
    if name.kind != "identifier"
        || !matches!(
            declared.kind.as_str(),
            "integral_type"
                | "floating_point_type"
                | "boolean_type"
                | "type_identifier"
                | "generic_type"
                | "array_type"
                | "scoped_type_identifier"
        )
    {
        return None;
    }
    Some((name.text.clone(), type_of_node(declared), name.start))
}

/// The key of the annotation element `key = Type.|` is the value of, and
/// where the pair starts: jdtls reads the pair as the assignment it
/// looks like.
fn element_pair_initialized_by(path: &[&Syn], receiver: &Syn) -> Option<(String, Position)> {
    let pair = path
        .iter()
        .rev()
        .find(|node| node.kind == "element_value_pair")?;
    let key = pair
        .children
        .first()
        .filter(|key| key.kind == "identifier")?;
    let value = pair.children.last()?;
    (value.start != key.start && value.covers(receiver.start))
        .then(|| (key.text.clone(), pair.start))
}

/// What jdtls takes for the expression of `x.|` in a file whose class is
/// left open at its end.
struct UnclosedClassExpression {
    expression: String,
    from: Position,
    written: Type,
    name: String,
}

/// Where a class is left open (no closing brace), jdtls's postfix engine
/// starts the expression at the name of the enclosing method's last
/// parameter, of that parameter's type, and runs it to the dot (measured:
/// `void m(String s, int i) { s.| ` is `i) { s`, an `int`); a method with
/// no parameter gets no template.
fn class_is_open(context: &Context<'_>) -> bool {
    context.written.tree.walk().iter().any(|node| {
        node.kind == "class_body"
            && node
                .children
                .last()
                .is_some_and(|last| last.kind == "}" && last.start == last.end)
    })
}

fn unclosed_class_expression(
    context: &Context<'_>,
    path: &[&Syn],
    name: &Syn,
) -> Option<UnclosedClassExpression> {
    if !class_is_open(context) {
        return None;
    }
    let method = path.iter().rev().find(|node| {
        matches!(
            node.kind.as_str(),
            "method_declaration" | "constructor_declaration"
        )
    })?;
    let parameter = method.child("parameters")?.all("formal_parameter").last()?;
    let parameter_name = parameter.child("name")?;
    let text = &context.written.text;
    let dot = offset_of(text, name.start)?.checked_sub(1)?;
    let expression = text
        .get(offset_of(text, parameter_name.start)?..dot)?
        .to_owned();
    let written = type_of_node(parameter.child("type")?);
    let simple = written.name.rsplit('.').next().unwrap_or(&written.name);
    let suggested = match simple {
        "int" | "long" | "short" | "byte" | "char" | "boolean" | "float" | "double"
            if written.dimensions == 0 =>
        {
            simple[..1].to_owned()
        }
        _ => super::templates::decapitalized(simple),
    };
    Some(UnclosedClassExpression {
        expression,
        from: parameter_name.start,
        written,
        name: suggested,
    })
}

/// What jdtls writes around `receiver.|`. Its postfix engine reads the
/// expression from a recovered syntax tree, so what follows the dot decides
/// whether it can tell the expression's type: if not, only the templates
/// that fit any expression (`cast`, `par`, `var`) are offered.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PostfixShape {
    Typed,
    Untyped,
    None,
}

/// Measured against jdtls (a recorded answer per row):
/// - A type's own name at the start of a statement gets nothing.
/// - Inside an initializer, an argument, a condition or a `return`, a `;`,
///   `,` or `)` right after the dot leaves the type unknown.
/// - At the start of a statement, so does a statement that starts with one
///   of the keywords below, a block, `--`, or a local declaration
///   (`String x`, `int[] z`); a primitive's declaration, a modifier, a
///   literal, `new`, `throw` or a call do not.
fn postfix_shape(
    context: &Context<'_>,
    path: &[&Syn],
    receiver: &Syn,
    names_a_type: bool,
) -> PostfixShape {
    const BREAKS: &[&str] = &[
        "if",
        "for",
        "while",
        "do",
        "switch",
        "try",
        "synchronized",
        "assert",
        "break",
        "continue",
        "return",
        "this",
        "super",
        "var",
    ];
    let text = &context.written.text;
    let chain_start = receiver_chain_start(path, receiver);
    let Some(before) = offset_of(text, chain_start).map(|offset| text[..offset].trim_end()) else {
        return PostfixShape::Typed;
    };
    // A literal's type needs no recovered name.
    if receiver.kind.ends_with("literal") {
        return PostfixShape::Typed;
    }
    let statement = before.is_empty() || before.ends_with([';', '{', '}']);
    if names_a_type && statement {
        return PostfixShape::None;
    }
    let after = text_after(context).trim_start();
    let first = after.chars().next();
    if !statement {
        return if matches!(first, Some(';' | ',' | ')')) {
            PostfixShape::Untyped
        } else {
            PostfixShape::Typed
        };
    }
    let word: String = after
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
        .collect();
    if matches!(first, Some('{')) || after.starts_with("--") || BREAKS.contains(&word.as_str()) {
        return PostfixShape::Untyped;
    }
    // `Type name` or `type[]`: a declaration whose type is the dotted name.
    let rest = after[word.len()..].trim_start();
    let primitive = [
        "boolean", "byte", "char", "short", "int", "long", "float", "double",
    ]
    .contains(&word.as_str());
    let declaration = !word.is_empty()
        && !word.starts_with(char::is_numeric)
        && !super::JAVA_KEYWORDS.contains(&word.as_str())
        && rest.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == '[');
    if declaration || (primitive && rest.starts_with('[')) {
        return PostfixShape::Untyped;
    }
    PostfixShape::Typed
}

/// The local `String name = """…""".` is the initializer of: jdtls writes a
/// postfix template around `name = """…"""`, the declaration's own `name =`
/// included, as the name, the type it is declared as, and where its
/// declarator starts.
fn text_block_initialized_by(path: &[&Syn], receiver: &Syn) -> Option<(String, Type, Position)> {
    if receiver.kind != "string_literal" || !receiver.text.starts_with("\"\"\"") {
        return None;
    }
    let at = path
        .iter()
        .rposition(|node| node.kind == "variable_declarator")?;
    let declarator = path[at];
    let local = path.get(at.checked_sub(1)?)?;
    if local.kind != "local_variable_declaration" {
        return None;
    }
    let name = declarator.child("name")?;
    local
        .child("type")
        .map(|written| (name.text.clone(), type_of_node(written), declarator.start))
}

/// What a statement the parser could not finish wants of the expression
/// at `receiver`, read from the text before it: the declared type of
/// `int value = |`, the return type of `return |`.
fn expected_from_text(file: &FileView, path: &[&Syn], receiver: &Syn) -> Option<String> {
    let line = file.text.lines().nth(receiver.start.line as usize)?;
    let before: String = line.chars().take(receiver.start.column as usize).collect();
    let before = before.trim();
    if before == "return" {
        let method = path
            .iter()
            .rev()
            .find(|node| node.kind == "method_declaration")?;
        return method
            .child("type")
            .map(|written| crate::feature::semantic::type_of_node(written).written());
    }
    let declared = before.strip_suffix('=')?.trim_end();
    let (written, name) = declared.rsplit_once(char::is_whitespace)?;
    let is_name = name
        .chars()
        .all(|character| character.is_alphanumeric() || character == '_');
    let written = written.trim();
    let written = written
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or(written);
    let is_type = !written.is_empty()
        && written
            .chars()
            .all(|character| character.is_alphanumeric() || "_$.<>[], ?".contains(character));
    (is_name && is_type && written != "return").then(|| written.to_owned())
}

/// `int |` in a block: the name jdtls suggests for a variable of a
/// primitive type, its initial (`i`).
fn variable_name_after_primitive(context: &Context<'_>) -> Option<Vec<Offer>> {
    if !context.prefix.is_empty() || !super::templates::in_a_block(&context.path) {
        return None;
    }
    let text = text_before(context);
    let line = text.rsplit('\n').next()?;
    let (before, word) = line
        .trim_end_matches(' ')
        .rsplit_once(|c: char| !c.is_alphanumeric())
        .map_or(("", line.trim_end_matches(' ')), |(before, word)| {
            (before, word)
        });
    let declares = line.ends_with(' ')
        && (before.trim().is_empty() || before.trim().ends_with([';', '{', '}']));
    let initial = match word {
        "int" => 'i',
        "long" => 'l',
        "short" => 's',
        "byte" => 'b',
        "char" => 'c',
        "boolean" => 'b',
        "float" => 'f',
        "double" => 'd',
        _ => return None,
    };
    if !declares
        || text_after(context)
            .trim_start()
            .starts_with(|c: char| c.is_alphanumeric())
    {
        return None;
    }
    let name = initial.to_string();
    Some(vec![Offer {
        rank: format!("{LOCAL}{name}"),
        name,
        kind: super::OfferKind::Local,
        shown: super::Shown {
            kind: Some(super::ItemKind::Variable),
            description: Some(word.to_owned()),
            ..super::Shown::default()
        },
        relevance: Some(48),
        ..Offer::default()
    }])
}

pub(super) fn contextual(context: &Context<'_>) -> Vec<Offer> {
    let Context {
        snapshot,
        file,
        path,
        name,
        prefix,
        ..
    } = context;
    if enclosing_kind(path, "import_declaration").is_some() {
        return import_offers(context);
    }
    if let Some(offers) = variable_name_after_primitive(context) {
        return offers;
    }
    // A type argument (`Box<Do|>`): any type fits, which JDT weighs in.
    if enclosing_kind(path, "type_arguments").is_some()
        && !path
            .iter()
            .any(|node| node.kind == "object_creation_expression")
        && prefix.chars().next().is_some_and(char::is_uppercase)
    {
        let mut offers = ranked_types(context, true);
        for offer in &mut offers {
            offer.relevance = offer
                .relevance
                .map(|relevance| relevance + super::relevance::EXPECTED_TYPE);
        }
        return offers;
    }
    if let Some(receiver) = receiver_of(path, name) {
        // `Shape.ar|(…)`: a call on a type's own name, which jdtls offers no
        // member types or implicit enum methods for, once a name is begun.
        // A value's members are the same whatever follows the name.
        let calling = !prefix.is_empty()
            && path.iter().rev().any(|node| {
                node.kind == "method_invocation"
                    && node
                        .child("name")
                        .is_some_and(|called| called.start == name.start)
            });
        // `(NodeList) expression.e|(…)`: a cast wants what it may narrow
        // or widen.
        let cast_type = path
            .iter()
            .rev()
            .find(|node| {
                node.children
                    .iter()
                    .any(|child| child.start == name.start && child.kind == name.kind)
            })
            .and_then(|access| {
                let at = path
                    .iter()
                    .position(|node| node.start == access.start && node.end == access.end)?;
                let parent = path.get(at.checked_sub(1)?)?;
                (parent.kind == "cast_expression")
                    .then(|| {
                        parent
                            .child("type")
                            .map(crate::feature::semantic::type_of_node)
                    })
                    .flatten()
            })
            .map(|written| written.written());
        let cast = cast_type.is_some();
        // What the place wants (`int value = Units.|`) ranks first. An
        // argument is wanted as the parameter at its position of every
        // overload of the call, and members are weighed by the name of the
        // first overload with one, as jdtls reads them.
        let access = path.iter().rev().find(|node| {
            node.children
                .iter()
                .any(|child| child.start == name.start && child.kind == name.kind)
        });
        let argument = access.and_then(|access| snapshot.argument_wanted(access, file));
        let (own, also_expected, parameter_name) = match argument {
            Some(wanted) => (
                wanted.own,
                wanted
                    .others
                    .iter()
                    .map(|other| other.written())
                    .collect::<Vec<_>>(),
                wanted.name,
            ),
            None => (
                access.and_then(|access| snapshot.expected_type_of(access, file)),
                Vec::new(),
                None,
            ),
        };
        let expected = own
            .map(|expected| expected.written())
            .or(cast_type)
            .or_else(|| expected_from_text(file, path, receiver));
        let start = receiver_chain_start(path, receiver);
        // `take(c.|(1))`: jdtls reads the call as the expression the
        // template is written around.
        let call = holds_one_argument(text_after(context))
            .then(|| {
                super::templates::enclosing_call(context, start, super::in_recovered_body(path))
            })
            .flatten();
        let mut offers = members(
            snapshot,
            file,
            receiver,
            prefix,
            super::Ask {
                calling,
                expected: expected.as_deref(),
                cast,
                request: Some(&super::Request {
                    cursor: Position {
                        line: name.start.line,
                        column: name.start.column + prefix.encode_utf16().count() as u32,
                    },
                    also_expected: &also_expected,
                    parameter_name: parameter_name.as_deref(),
                }),
            },
            // `value.|(arguments)` in a body jdtls recovers its parse of: a call.
            (super::in_recovered_body(path)
                && text_after(context)
                    .trim_start_matches(|character: char| {
                        character.is_alphanumeric() || character == '_'
                    })
                    .starts_with('('))
                || call.as_ref().is_some_and(|call| call.methods_only),
        );
        // In an annotation's value, `Name.class` only where a class is
        // wanted.
        if enclosing_kind(path, "annotation_argument_list").is_some()
            && element_type(context).is_some_and(|wanted| wanted.name != "Class")
        {
            offers.retain(|offer| {
                !(offer.name == "class"
                    && offer
                        .shown
                        .detail
                        .as_deref()
                        .is_some_and(|detail| detail.starts_with("class : ")))
            });
        }
        // `new com.demo.data.ArrayL|`: the constructors of the types.
        if creates_an_object(context) || written_after_new(context, start) {
            return creations(context, offers, Some(start));
        }
        // `java.util.List|`: the type, written as qualified as it is.
        // `a.var|`: the postfix templates of what the value is.
        let names_a_type = super::names_a_type(snapshot, file, receiver);
        // `private T name = Type.|` with another member after it: jdtls
        // reads the unterminated initializer as the expression
        // `name = Type`, of the type the field is declared as.
        let initialized = if prefix.is_empty() {
            field_initialized_by(path, receiver)
                .or_else(|| text_block_initialized_by(path, receiver))
                .map(|(declared, written, from)| (declared, Some(written), from, false))
                .or_else(|| {
                    loose_field_initialized_by(path, receiver)
                        .map(|(declared, written, from)| (declared, Some(written), from, true))
                })
                .or_else(|| {
                    element_pair_initialized_by(path, receiver)
                        .map(|(declared, from)| (declared, None, from, names_a_type))
                })
        } else {
            None
        };
        // A name right after the cursor (`value.|name(…)`) is what the
        // expression goes on with: jdtls writes no template around it.
        let continues = text_after(context)
            .starts_with(|next: char| next.is_alphanumeric() || next == '_' || next == '$');
        let shape = postfix_shape(context, path, receiver, names_a_type);
        if continues || shape == PostfixShape::None {
            // none
        } else if let Some((declared, written, from, as_a_type)) = initialized {
            offers.extend(super::templates::postfix(
                context,
                receiver,
                super::templates::Around {
                    written_type: written.as_ref().filter(|_| shape != PostfixShape::Untyped),
                    from,
                    as_a_type,
                    initializes: Some(&declared),
                    call: None,
                    untyped: shape == PostfixShape::Untyped,
                    around: None,
                },
            ));
        } else if (super::names_a_value(snapshot, file, receiver) || names_a_type)
            // `Collector.|findFirst(…)`, `Collector.|(…)`: jdtls reads a call
            // of the type's, whose receiver is no value to postfix.
            && !(names_a_type
                && text_after(context).starts_with(|next: char| next == '(' || next.is_alphanumeric() || next == '_' || next == '$'))
        {
            let written = if names_a_type {
                None
            } else {
                super::type_of_receiver(snapshot, file, receiver)
            };
            let call = call.filter(|_| !names_a_type);
            // A class the file leaves open makes jdtls's tree begin the
            // expression at the method's last parameter.
            let broken = unclosed_class_expression(context, path, name);
            // ... and none where that method has none.
            let leaves_open = broken.is_none()
                && class_is_open(context)
                && enclosing_kind(path, "method_declaration").is_some();
            if !leaves_open {
                offers.extend(super::templates::postfix(
                    context,
                    receiver,
                    super::templates::Around {
                        written_type: broken
                            .as_ref()
                            .map(|broken| &broken.written)
                            .or(written.as_ref().filter(|_| shape != PostfixShape::Untyped)),
                        from: broken
                            .as_ref()
                            .map_or(call.as_ref().map_or(start, |call| call.start), |broken| {
                                broken.from
                            }),
                        as_a_type: names_a_type,
                        initializes: None,
                        call: call.as_ref(),
                        untyped: broken.is_some() || shape == PostfixShape::Untyped,
                        around: broken
                            .as_ref()
                            .map(|broken| (broken.expression.as_str(), broken.name.as_str())),
                    },
                ));
            }
        }
        for offer in &mut offers {
            // A member type (`Order.OrderBuilder`) is written by its name.
            if offer.kind == super::OfferKind::Type
                && !offer.member
                && let Some(qualified) = &offer.qualified
                && enclosing_kind(path, "import_declaration").is_none()
            {
                offer.shown.insert = Some(qualified.clone());
                offer.shown.replaces = Some(start);
            }
        }
        return offers;
    }
    if names_an_annotation(path, name) {
        return annotation_types(context);
    }
    if enclosing_kind(path, "switch_label").is_some() {
        return switch_constants(snapshot, file, name.start);
    }
    if enclosing_kind(path, "annotation_argument_list").is_some() {
        if !is_element_value(path, name) {
            return annotation_elements(snapshot, file, path);
        }
        return element_values(context);
    }
    if is_declared_name(path, name) {
        return Vec::new();
    }
    if wants_a_type(context) {
        return types(context);
    }
    if !in_a_body(path) {
        let mut offers = unit_keywords(context);
        offers.extend(super::templates::unit(context));
        return offers;
    }
    if let Some(offers) = argument_offers(context) {
        return offers;
    }
    let expected = expected_type(context);
    if after_new(context) {
        // `Arr[] ages = new |`: the array the place wants, and nothing else.
        if let Some(expected) = expected
            .as_ref()
            .filter(|expected| expected.dimensions > 0 && prefix.is_empty())
        {
            let written = expected.written();
            return vec![Offer {
                name: written.clone(),
                rank: format!("{EXPECTED}{written}"),
                kind: super::OfferKind::Type,
                shown: super::Shown {
                    kind: Some(super::ItemKind::Class),
                    detail: Some(written.clone()),
                    insert: Some(format!(
                        "{}[$1]$0{}",
                        expected.name,
                        "[]".repeat(expected.dimensions - 1)
                    )),
                    snippet: true,
                    no_import: true,
                    ..super::Shown::default()
                },
                ..Offer::default()
            }];
        }
        let mut offers = ranked_types(context, true);
        if prefix.chars().count() == 1 {
            offers = named_by_the_file(context, offers);
        }
        if let Some(expected) = &expected {
            offers.push(expected_offer(context, expected));
        }
        return creations(context, offers, None);
    }
    if starts_a_member(path, name) || starts_a_recovered_member(path, name) {
        // Ranked by JDT's relevance, as jdtls ranks them here.
        use super::relevance;
        let mut offers = ranked_types(context, true);
        offers.extend(overridable(context).into_iter().map(|mut offer| {
            offer.relevance = Some(
                relevance::BASE
                    + relevance::OVERRIDE
                    + relevance::case(&offer.name, prefix)
                    + offer.relevance.unwrap_or(0),
            );
            offer
        }));
        offers.extend(accessors(context));
        // In a type's body jdtls writes some keywords with the space after
        // them.
        // `default` only in an interface's body.
        let in_interface = body_kind(context) == "interface";
        offers.extend(
            keywords(MEMBER_KEYWORDS)
                .into_iter()
                .filter(|offer| in_interface || offer.name != "default")
                .map(|mut offer| {
                    if SPACED_KEYWORDS.contains(&offer.name.as_str()) {
                        offer.shown.insert = Some(format!("{} ", offer.name));
                    }
                    offer.relevance = Some(relevance::BASE + relevance::case(&offer.name, prefix));
                    offer
                }),
        );
        offers.extend(super::templates::members(context));
        return offers;
    }
    let mut offers = Vec::new();
    let only_values = false;
    offers.extend(
        in_scope(context)
            .into_iter()
            .filter(|value| match &expected {
                Some(expected) => {
                    value.is_void || !only_values || value.converts_to(context, expected)
                }
                None => true,
            })
            .map(|value| {
                let mut offer = value.offer;
                // Where a value is wanted, a method returning none comes
                // after the types that spell the prefix's case, as JDT
                // ranks it.
                if value.is_void && expected.is_some() {
                    offer.rank = format!("{VOID_METHOD}{}", offer.name);
                }
                offer
            }),
    );
    offers.extend(statically_imported(context));
    if !only_values {
        offers.extend(types(context));
    }
    if let Some(expected) = &expected {
        offers.extend(lambda_offer(context, expected));
        offers.push(expected_offer(context, expected));
    }
    // A name begun may be a package's: `foo|` offers `foo`.
    if !prefix.is_empty() && !only_values {
        offers.extend(
            super::packages(snapshot, prefix)
                .into_iter()
                .map(|mut offer| {
                    offer.rank = format!("{PACKAGE}{}", offer.name);
                    offer.shown = super::shown::package(&offer.name);
                    offer
                }),
        );
    }
    if !prefix.is_empty() {
        let words = if starts_a_statement(context) {
            STATEMENT_KEYWORDS
        } else {
            EXPRESSION_KEYWORDS
        };
        // Ranked by JDT's relevance, as jdtls ranks them: before the types
        // of the same prefix.
        offers.extend(keywords(words).into_iter().map(|mut offer| {
            if SPACED_KEYWORDS.contains(&offer.name.as_str()) {
                offer.shown.insert = Some(format!("{} ", offer.name));
            }
            let case = super::relevance::case(&offer.name, prefix);
            offer.relevance = Some(super::relevance::BASE + case);
            // Spelled as typed, it outranks every type, though not what is
            // in scope.
            if case > 0 {
                offer.rank = format!("{KEYWORD_BEFORE_TYPES}{}", offer.name);
            }
            offer
        }));
    }
    if super::templates::in_a_block(path) {
        if starts_a_statement(context) || after_a_declared_name(path, name) {
            offers.extend(super::templates::statements(context));
        }
        // jdtls offers a class wherever a block's line ends, in an
        // expression too (`Consumer c = |`).
        offers.extend(super::templates::local_class(context));
    }
    offers
}

/// The value of an annotation's element: what has the element's type. A
/// text is a literal or a constant, never a type's name.
fn element_values(context: &Context<'_>) -> Vec<Offer> {
    let wanted = element_type(context);
    // A text is wanted only where the element is one `String`, not an
    // array of them (`@SuppressWarnings(value = |)`).
    let is_text = wanted
        .as_ref()
        .is_some_and(|wanted| wanted.name == "String" && wanted.dimensions == 0);
    let mut offers: Vec<Offer> = in_scope(context)
        .into_iter()
        // A value is a constant: no method is called for one.
        .filter(|value| !value.is_void && value.offer.kind != super::OfferKind::Method)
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
                    kind: super::OfferKind::Keyword,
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
        offers.extend(super::templates::plain_class(context));
    }
    offers
}

/// The type of the annotation element the placeholder is the value of.
fn element_type(context: &Context<'_>) -> Option<Type> {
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
fn names_an_annotation(path: &[&Syn], name: &Syn) -> bool {
    parent_of(path, name).is_some_and(|parent| {
        matches!(parent.kind.as_str(), "annotation" | "marker_annotation")
            && parent
                .child("name")
                .is_some_and(|named| named.start == name.start)
    })
}

/// The annotation types an annotation may name, ranked as types are.
fn annotation_types(context: &Context<'_>) -> Vec<Offer> {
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

fn wants_a_type(context: &Context<'_>) -> bool {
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
fn ends_with_word(text: &str, word: &str) -> bool {
    let text = text.trim_end();
    text.ends_with(word)
        && !text[..text.len() - word.len()]
            .chars()
            .next_back()
            .is_some_and(|character| character.is_alphanumeric() || character == '_')
}

/// The text written before the name being typed, from the start of the
/// file.
fn text_before(context: &Context<'_>) -> String {
    let text = &context.written.text;
    offset_of(text, context.name.start)
        .map(|offset| text[..offset].to_owned())
        .unwrap_or_default()
}

/// Whether the name starts a statement, where `if` or `while` may be
/// written, rather than being inside an expression.
fn starts_a_statement(context: &Context<'_>) -> bool {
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
fn after_a_declared_name(path: &[&Syn], name: &Syn) -> bool {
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
fn starts_a_recovered_member(path: &[&Syn], name: &Syn) -> bool {
    parent_of(path, name)
        .is_some_and(|parent| parent.kind == "ERROR" && opens_a_body(parent, name.start))
}

/// Whether a node the parser could not read holds `class Name {` (or an
/// interface's, enum's or record's) before `at`.
fn opens_a_body(node: &Syn, at: Position) -> bool {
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

fn keywords(words: &[&str]) -> Vec<Offer> {
    words
        .iter()
        .map(|word| Offer {
            name: (*word).to_owned(),
            rank: format!("{KEYWORD}{word}"),
            kind: super::OfferKind::Keyword,
            ..Offer::default()
        })
        .collect()
}

/// A lambda of the functional interface the place wants, as jdtls offers
/// it before everything: `(Integer t, Long u) ->`, writing the parameters'
/// names, documented with what the interface's method says.
fn lambda_offer(context: &Context<'_>, expected: &Type) -> Option<Offer> {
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
        kind: super::OfferKind::Method,
        shown: super::Shown {
            kind: Some(super::ItemKind::Method),
            description: returns,
            insert: Some(format!("{written} -> ${{0}}")),
            snippet: true,
            no_import: true,
            documentation: snapshot.javadoc_summary_of(&found),
            ..super::Shown::default()
        },
        ..Offer::default()
    })
}

/// The type the place wants, as jdtls offers it first: with its type
/// arguments (`List<java.lang.String>`).
fn expected_offer(context: &Context<'_>, expected: &Type) -> Offer {
    let qualified = context
        .snapshot
        .of_type(expected, context.file)
        .filter(|found| is_type_declaration(found.node))
        .map(|found| context.snapshot.qualified_type_name(found.file, found.node));
    let with_arguments = !expected.arguments.is_empty();
    Offer {
        name: expected.name.clone(),
        rank: format!("{EXPECTED}{}", expected.name),
        kind: super::OfferKind::Type,
        shown: super::Shown {
            label: with_arguments
                .then(|| super::shown::jdt_type(context.snapshot, context.file, expected)),
            detail: with_arguments
                .then(|| super::shown::qualified(context.snapshot, context.file, expected)),
            ..super::Shown::default()
        },
        qualified,
        ..Offer::default()
    }
}

/// Whether the cursor is inside a type's body, rather than between the
/// declarations of the file.
fn in_a_body(path: &[&Syn]) -> bool {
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
fn unit_keywords(context: &Context<'_>) -> Vec<Offer> {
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

/// Whether the name being typed at the top of a file follows a type's
/// modifier (`public |`).
pub(super) fn after_a_type_modifier(context: &Context<'_>) -> bool {
    let before = text_before(context);
    let last = before
        .trim_end()
        .rsplit(|character: char| character.is_whitespace() || matches!(character, ';' | '}' | '{'))
        .next()
        .unwrap_or_default();
    TYPE_MODIFIERS.contains(&last)
}

/// The text after what is typed of the name, to the end of the file.
/// Whether `after`, what follows a member's name, starts the parentheses of
/// a call with one argument written (`(1)`, `(c`), not none (`()`) or
/// several (`(1, 2)`): only then does jdtls read the member's call as the
/// expression its enclosing call's argument holds.
fn holds_one_argument(after: &str) -> bool {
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

fn text_after<'a>(context: &'a Context<'_>) -> &'a str {
    let text = &context.written.text;
    offset_of(text, context.name.start)
        .and_then(|offset| text.get(offset + context.prefix.len()..))
        .unwrap_or_default()
}

/// Whether the placeholder is the name a declaration declares: a variable
/// is being named, and nothing that exists is wanted there.
fn is_declared_name(path: &[&Syn], name: &Syn) -> bool {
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

fn parent_of<'a>(path: &[&'a Syn], name: &Syn) -> Option<&'a Syn> {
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
fn is_element_value(path: &[&Syn], name: &Syn) -> bool {
    path.iter().any(|node| {
        node.kind == "element_value_pair"
            && node
                .child("key")
                .is_some_and(|key| !(key.start == name.start && key.kind == name.kind))
    })
}

/// Right after `new`: a type is being created.
fn after_new(context: &Context<'_>) -> bool {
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
fn creates_an_object(context: &Context<'_>) -> bool {
    context.path.iter().any(|node| {
        node.kind == "object_creation_expression"
            && node
                .child("type")
                .is_some_and(|written| written.covers(context.name.start))
    })
}

/// Whether `new` is written right before `start`.
fn written_after_new(context: &Context<'_>, start: Position) -> bool {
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
fn receiver_chain_start(path: &[&Syn], receiver: &Syn) -> Position {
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

/// The offers of the types the file names already, somewhere else than
/// at the cursor, and of the workspace's types: what jdtls offers after
/// `new` on one letter, without searching the libraries.
fn named_by_the_file(context: &Context<'_>, offers: Vec<Offer>) -> Vec<Offer> {
    let snapshot = context.snapshot;
    let mut named: Vec<(&str, Option<String>)> = Vec::new();
    for node in context.written.tree.walk() {
        if node.kind == "type_identifier"
            && !node.covers(context.name.start)
            && !named.iter().any(|(name, _)| *name == node.text)
        {
            let qualified = snapshot
                .type_named(&node.text, context.written)
                .map(|found| snapshot.qualified_type_name(found.file, found.node));
            named.push((&node.text, qualified));
        }
    }
    let workspace: Vec<String> = snapshot
        .files
        .iter()
        .filter(|file| !file.library)
        .flat_map(|file| {
            types_of(file)
                .into_iter()
                .map(move |(_, declaration)| snapshot.qualified_type_name(file, declaration))
        })
        .collect();
    offers
        .into_iter()
        .filter(|offer| {
            let Some(qualified) = offer.qualified.as_deref() else {
                return true;
            };
            named
                .iter()
                .any(|(name, named)| *name == offer.name && named.as_deref() == Some(qualified))
                || workspace.iter().any(|known| known == qualified)
        })
        .collect()
}

/// What `new` offers of the types `offers` names, as jdtls does: a class's
/// constructors, each its own proposal (the default one where it declares
/// none); an interface's or abstract class's anonymous class. With no
/// prefix the types themselves stay beside them. `qualified_from` is where
/// a qualified name being written starts: the constructor writes it whole.
fn creations(
    context: &Context<'_>,
    offers: Vec<Offer>,
    qualified_from: Option<Position>,
) -> Vec<Offer> {
    let snapshot = context.snapshot;
    let file = context.file;
    let mut created = Vec::new();
    let wanted = expected_type(context);
    let expected = wanted
        .as_ref()
        .and_then(|expected| snapshot.of_type(expected, file))
        .map(|found| snapshot.qualified_type_name(found.file, found.node));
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
                kind: super::OfferKind::Type,
                constructs: true,
                shown: super::Shown {
                    kind: Some(super::ItemKind::Constructor),
                    label: Some(nested),
                    description: Some("Anonymous Inner Type".to_owned()),
                    detail: (!context.prefix.is_empty()).then(|| qualified.clone()),
                    insert: Some(format!("{written_name}() {{\n\t${{0}}\n}}{end}")),
                    snippet: true,
                    replaces: qualified_from,
                    ..super::Shown::default()
                },
                qualified: offer.qualified.clone(),
                declarations: vec![super::Proposed {
                    parameters: Some(Vec::new()),
                    ..super::Proposed::default()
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
            let declarations: Vec<super::Proposed> = if constructors.is_empty() {
                vec![super::Proposed {
                    parameters: Some(Vec::new()),
                    shown: constructor_shown(
                        &qualified,
                        &found.name.text,
                        &[],
                        &created_name,
                        &[],
                        qualified_from,
                    ),
                    ..super::Proposed::default()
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
                        let shown = super::Shown {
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
                        super::Proposed {
                            shown,
                            parameters: Some(written),
                            names,
                            deprecated: super::shown::deprecated(constructor.node),
                            index,
                            ..super::Proposed::default()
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
                kind: super::OfferKind::Type,
                constructs: true,
                in_order: true,
                relevance: offer.relevance,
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

/// A constructor as jdtls shows it after `new`: `Name(String text)`, its
/// qualified name as detail, the call it writes.
fn constructor_shown(
    qualified: &str,
    name: &str,
    written: &[String],
    written_name: &str,
    names: &[String],
    replaces: Option<Position>,
) -> super::Shown {
    let arguments: Vec<String> = names
        .iter()
        .enumerate()
        .map(|(index, name)| format!("${{{}:{name}}}", index + 1))
        .collect();
    super::Shown {
        kind: Some(super::ItemKind::Constructor),
        detail: Some(format!("{qualified}.{name}({})", written.join(", "))),
        insert: Some(format!("{written_name}({})", arguments.join(", "))),
        snippet: !arguments.is_empty(),
        replaces,
        ..super::Shown::default()
    }
}

/// Whether nothing but `;` (or the end of the line) follows the cursor,
/// in a declaration or a statement: what is written there ends it.
fn ends_the_statement(context: &Context<'_>) -> bool {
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

/// The types a name may stand for: with no prefix, the file's own; with
/// one, every type of the workspace and its libraries starting with it.
fn types(context: &Context<'_>) -> Vec<Offer> {
    ranked_types(context, false)
}

/// [`types`], each with JDT's relevance where `ranked`
/// ([`super::Offer::relevance`]): more for a type the file names without an
/// import (`java.lang`'s most), less for one of the JDK's internals, and
/// more where it is spelled as the prefix is.
fn ranked_types(context: &Context<'_>, ranked: bool) -> Vec<Offer> {
    // JDT's relevance of each type found, by its qualified name.
    let mut relevances: std::collections::HashMap<String, i32> = std::collections::HashMap::new();
    // Each name with the qualified name of the type it is, where known:
    // types of one name in different packages are offered each.
    let mut names: Vec<(String, Option<String>)> = Vec::new();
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
    let mut recovered: Vec<(String, super::ItemKind)> = Vec::new();
    let mut recovered_package: Option<String> = None;
    if context.prefix.is_empty() {
        for (name, declaration) in types_of(context.file) {
            if ranked {
                relevances.insert(
                    snapshot.qualified_type_name(context.file, declaration),
                    type_relevance("", true, false),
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
                    let named = package == own_package
                        || imported.iter().any(|import| {
                            !import.is_static
                                && (import.name == qualified
                                    || (import.wildcard && import.name == package))
                        });
                    if ranked {
                        relevances
                            .insert(qualified.clone(), type_relevance(&package, named, false));
                    }
                    add(name, Some(qualified));
                }
            }
        }
        if let Some(libraries) = snapshot.libraries() {
            let imported = imports(context.written);
            let own_package = snapshot.package(context.written).unwrap_or_default();
            for (name, mut packages) in libraries.types_starting_in_packages(context.prefix) {
                // jdtls ranks the types of a name alike but for one the file
                // names without an import (first) and an internal one of the
                // JDK's (`com.sun.…`, last); alike, by package.
                let named_already = |package: &str| {
                    package == own_package
                        || package == "java.lang"
                        || imported.iter().any(|import| {
                            !import.is_static
                                && if import.wildcard {
                                    import.name == package
                                } else {
                                    import.name == format!("{package}.{name}")
                                }
                        })
                };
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
                    if ranked {
                        let relevance = type_relevance(
                            &package,
                            named_already(&package),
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
            let shown = recovered
                .iter()
                .find(|(known, _)| *known == name && qualified.is_none())
                .map(|(_, kind)| super::Shown {
                    kind: Some(*kind),
                    description: recovered_package.clone(),
                    detail: Some(
                        recovered_package
                            .as_ref()
                            .map_or(name.clone(), |package| format!("{package}.{name}")),
                    ),
                    ..super::Shown::default()
                })
                .unwrap_or_default();
            let relevance = qualified
                .as_ref()
                .and_then(|qualified| relevances.get(qualified))
                .map(|relevance| relevance + super::relevance::case(&name, context.prefix));
            Offer {
                rank: format!("{TYPE}{ranked_name}"),
                name,
                kind: super::OfferKind::Type,
                qualified,
                shown,
                relevance,
                ..Offer::default()
            }
        })
        .collect();
    offers.extend(parameters.into_iter().map(|name| Offer {
        rank: format!("{TYPE}{name}"),
        kind: super::OfferKind::Type,
        shown: super::Shown {
            kind: Some(super::ItemKind::Class),
            detail: Some(name.clone()),
            ..super::Shown::default()
        },
        name,
        ..Offer::default()
    }));
    offers
}

/// The name of the generic class around an inner class `declaration`
/// the cursor is in, as jdtls labels the inner one by it.
fn generic_outer(context: &Context<'_>, declaration: &Syn) -> Option<String> {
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
fn recovered_types(tree: &Syn) -> Vec<(String, super::ItemKind)> {
    let mut names = Vec::new();
    for node in tree.walk() {
        if node.kind != "ERROR" {
            continue;
        }
        for pair in node.children.windows(2) {
            let kind = match pair[0].kind.as_str() {
                "class" => super::ItemKind::Class,
                "interface" => super::ItemKind::Interface,
                "enum" => super::ItemKind::Enum,
                "record" => super::ItemKind::Struct,
                _ => continue,
            };
            if is_identifier(&pair[1]) && pair[1].text != PROBE {
                names.push((pair[1].text.clone(), kind));
            }
        }
    }
    names
}

/// Whether `name` starts with `prefix`, whatever the case.
pub(super) fn starts_with(name: &str, prefix: &str) -> bool {
    name.to_lowercase().starts_with(&prefix.to_lowercase())
}

/// [`starts_with`], or the camel-case match of a type's name.
fn names_a_type_by(name: &str, prefix: &str) -> bool {
    starts_with(name, prefix)
        || (prefix.chars().skip(1).any(char::is_uppercase)
            && crate::feature::query::camel_case_matches(prefix, name))
}

/// Whether an offer matches what is typed, as jdtls matches it: a type or
/// a member of a receiver whatever the case (`ru` finds `Runnable`, `c`
/// finds the constant `CANON_EQ` of `Pattern.c|`), anything else with its
/// first letter as typed (`A` does not find `args`).
pub(super) fn matches(offer: &Offer, prefix: &str) -> bool {
    let is_a_type = offer.member || offer.rank.starts_with([TYPE, EXPECTED]);
    let first_letter = |text: &str| text.chars().next();
    if offer.kind == super::OfferKind::Type && is_a_type && !offer.member {
        return names_a_type_by(&offer.name, prefix);
    }
    starts_with(&offer.name, prefix)
        && (is_a_type || first_letter(&offer.name) == first_letter(prefix))
}

/// A name in scope, with what is known of its type.
struct Value<'a> {
    offer: Offer,
    is_void: bool,
    found: Option<Found<'a>>,
}

impl Value<'_> {
    fn converts_to(&self, context: &Context<'_>, expected: &Type) -> bool {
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
fn assignable(context: &Context<'_>, from: &Type, to: &Type) -> bool {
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
    let Some(declaration) = context.snapshot.of_type(from, context.file) else {
        return false;
    };
    context
        .snapshot
        .with_supertypes(&declaration)
        .iter()
        .any(|above| above.name.text == to.name)
}

fn is_primitive(name: &str) -> bool {
    name.starts_with(|character: char| character.is_lowercase())
}

/// A primitive's box, any other type itself.
fn boxed(name: &str) -> &str {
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
fn in_scope<'a>(context: &Context<'a>) -> Vec<Value<'a>> {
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
            || super::Shown {
                kind: Some(super::ItemKind::Variable),
                description: recovered_type.clone(),
                ..super::Shown::default()
            },
            |found| super::shown::variable(snapshot, file, found),
        );
        values.push(Value {
            found,
            offer: Offer {
                rank: format!("{LOCAL}{local}"),
                name: local,
                kind: super::OfferKind::Local,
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
fn member_offer(context: &Context<'_>, owner: &Found<'_>, found: &Found<'_>, group: char) -> Offer {
    let snapshot = context.snapshot;
    let named = &found.name.text;
    let is_method = found.node.kind == "method_declaration";
    let declarations = if is_method {
        let mut overloads: Vec<super::Proposed> = Vec::new();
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
        vec![super::Proposed {
            shown: super::shown::field(snapshot, context.file, owner, found),
            deprecated: super::shown::deprecated(found.node),
            ..super::Proposed::default()
        }]
    };
    Offer {
        name: named.clone(),
        rank: format!("{group}{named}"),
        kind: if is_method {
            super::OfferKind::Method
        } else {
            super::OfferKind::Field
        },
        declarations,
        ..Offer::default()
    }
}

/// One overload of a method, as a proposal shows it.
fn proposed_method(
    context: &Context<'_>,
    owner: &Found<'_>,
    found: &Found<'_>,
    index: usize,
) -> super::Proposed {
    // JDT writes a parameter's type arguments without spaces.
    let written: Vec<String> = context
        .snapshot
        .parameters_written(found)
        .iter()
        .map(|parameter| crate::feature::signature::jdt_written(parameter))
        .collect();
    let (shown, names) = super::shown::method(context.snapshot, owner, found, &written);
    super::Proposed {
        returns: context.snapshot.return_written(found),
        parameters: Some(written),
        names,
        shown,
        deprecated: super::shown::deprecated(found.node),
        index,
        ..super::Proposed::default()
    }
}

/// Locals the parser could not read as declarations: `String s` before
/// the placeholder in a statement it gave up on.
fn recovered_locals(context: &Context<'_>) -> Vec<(String, String)> {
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

/// The variables in scope, nearest first: the one being declared, the
/// locals and parameters, then the fields of the types around; with
/// `references_only`, those of a reference type alone.
pub(super) fn variables_in_scope(context: &Context<'_>, references_only: bool) -> Vec<String> {
    let snapshot = context.snapshot;
    // A variable typed by a type parameter (`T item`) is no reference
    // jdtls's templates read: it leaves it out as it leaves out a primitive.
    let parameters: Vec<String> = context
        .path
        .iter()
        .filter_map(|node| node.child("type_parameters"))
        .flat_map(|declared| declared.all("type_parameter"))
        .filter_map(|parameter| parameter.children.iter().find(|child| is_identifier(child)))
        .map(|named| named.text.clone())
        .collect();
    let primitive = |written: &str| {
        is_primitive(written.trim())
            || parameters
                .iter()
                .any(|parameter| parameter == written.trim())
    };
    let mut names: Vec<String> = Vec::new();
    if let Some(name) = declaring(context) {
        let written = written_declaration(context).map(|(written, _)| written.written());
        if !references_only || written.as_deref().is_none_or(|written| !primitive(written)) {
            names.push(name);
        }
    }
    names.extend(
        recovered_locals(context)
            .into_iter()
            .rev()
            .filter(|(_, written)| !references_only || !primitive(written))
            .map(|(name, _)| name),
    );
    names.extend(in_scope(context).into_iter().filter_map(|value| {
        let is_variable = matches!(
            value.offer.kind,
            super::OfferKind::Local | super::OfferKind::Field
        );
        let reference = || {
            value
                .found
                .as_ref()
                .and_then(|found| snapshot.type_of_declaration(found))
                .is_none_or(|written| written.dimensions > 0 || !primitive(&written.name))
        };
        (is_variable && (!references_only || reference())).then_some(value.offer.name)
    }));
    let mut seen = Vec::new();
    names.retain(|name| {
        let new = !seen.contains(name);
        seen.push(name.clone());
        new
    });
    names
}

/// The nearest variable in scope, a local, a parameter or a field, that is a
/// `boolean`: what a template asks for a condition reads.
pub(super) fn boolean_in_scope(context: &Context<'_>) -> Option<String> {
    let snapshot = context.snapshot;
    in_scope(context).into_iter().find_map(|value| {
        let is_variable = matches!(
            value.offer.kind,
            super::OfferKind::Local | super::OfferKind::Field
        );
        let written = snapshot.type_of_declaration(value.found.as_ref()?)?;
        (is_variable
            && written.dimensions == 0
            && matches!(written.name.as_str(), "boolean" | "Boolean"))
        .then_some(value.offer.name)
    })
}

/// The variable whose initializer the placeholder is in.
fn declaring(context: &Context<'_>) -> Option<String> {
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
fn written_declaration(context: &Context<'_>) -> Option<(Type, String)> {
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

/// A type as it is written: `java.util.List<String>[]` is a `List` with a
/// dimension.
fn written_type(written: &str) -> Type {
    let dimensions = written.matches("[]").count();
    let raw = written
        .split('<')
        .next()
        .unwrap_or(written)
        .trim_end_matches("[]")
        .trim();
    Type {
        name: raw.rsplit('.').next().unwrap_or(raw).to_owned(),
        dimensions,
        ..Type::default()
    }
}

/// The members a type and its supertypes declare that the file may name,
/// without those of the types nested in them, nearest first.
/// Whether a member belongs to its type, not to an instance of it.
fn is_static_member(member: &Syn) -> bool {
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
fn with_implicit_supertypes<'a>(context: &Context<'a>, of: &Found<'a>) -> Vec<Found<'a>> {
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

fn own_members<'a>(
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
                    || super::reachable(context.snapshot, context.file, &owner, member))
            {
                found.push((member, named, owner.clone()));
            }
        }
    }
    found
}

fn body_of(declaration: &Syn) -> Option<&Syn> {
    declaration.children.iter().find(|child| {
        matches!(
            child.kind.as_str(),
            "class_body" | "interface_body" | "enum_body" | "annotation_type_body"
        )
    })
}

/// The type the value being written is wanted as: what the variable it
/// initializes or is assigned to is declared as.
fn expected_type(context: &Context<'_>) -> Option<Type> {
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
fn argument_offers(context: &Context<'_>) -> Option<Vec<Offer>> {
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
        parameters.len() >= written.len()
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
    let declarations: Vec<super::Proposed> = call_overloads(context, &call)
        .iter()
        .filter(|(_, member)| fits(member))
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
        rank: format!("{EXPECTED}{}", call.name),
        name: call.name.clone(),
        kind: super::OfferKind::Method,
        declarations,
        ..Offer::default()
    }];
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
fn anonymous_in_parentheses(context: &Context<'_>, call: &OpenCall) -> Option<Offer> {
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
    Some(Offer {
        name: call.name.clone(),
        rank: format!("{EXPECTED}{}", call.name),
        kind: super::OfferKind::Type,
        declarations: vec![super::Proposed {
            parameters: Some(Vec::new()),
            shown: super::Shown {
                kind: Some(super::ItemKind::Class),
                description: Some("Anonymous Inner Type".to_owned()),
                insert: Some(format!("() {{\n\t${{0}}\n}}{end}")),
                snippet: true,
                replaces: from,
                replaces_to: to,
                no_import: true,
                ..super::Shown::default()
            },
            ..super::Proposed::default()
        }],
        ..Offer::default()
    })
}

/// The arguments of `call` written whole before the cursor, each with its
/// type where it is a name in scope.
fn written_arguments(context: &Context<'_>, call: &OpenCall) -> Vec<Option<Type>> {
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
struct OpenCall {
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
fn open_call(context: &Context<'_>) -> Option<OpenCall> {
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
        || super::JAVA_KEYWORDS.contains(&name.as_str())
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

pub(super) fn offset_of(text: &str, at: Position) -> Option<usize> {
    let mut offset = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index == at.line as usize {
            let column: usize = line
                .chars()
                .take(at.column as usize)
                .map(char::len_utf8)
                .sum();
            return Some(offset + column);
        }
        offset += line.len();
    }
    None
}

/// The types the parameter at the placeholder's position of every
/// overload of the call takes.
fn parameter_types(context: &Context<'_>, call: &OpenCall) -> Vec<Type> {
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
fn call_overloads<'a>(context: &Context<'a>, call: &OpenCall) -> Vec<(Found<'a>, Found<'a>)> {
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
            Some(object) => super::type_of_receiver(snapshot, file, object)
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

/// The methods of the supertypes a member written here may override,
/// those the class does not declare already.
/// The kind of the type whose body the name is in: `class`, `interface`,
/// `record` or `enum`. A body left open is read with the parser's
/// recovery, which may not keep the declaration: the text says what it is.
pub(super) fn body_kind(context: &Context<'_>) -> &'static str {
    let text = context.written.text.as_str();
    let unclosed = text.matches('{').count() > text.matches('}').count();
    let declaration = context
        .path
        .iter()
        .rev()
        .find(|node| is_type_declaration(node));
    if let Some(declaration) = declaration.filter(|_| !unclosed) {
        return match declaration.kind.as_str() {
            "interface_declaration" | "annotation_type_declaration" => "interface",
            "record_declaration" => "record",
            "enum_declaration" => "enum",
            _ => "class",
        };
    }
    let before = text_before(context);
    let words: Vec<&str> = before
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .collect();
    words
        .iter()
        .rev()
        .find_map(|word| match *word {
            "interface" => Some("interface"),
            "record" => Some("record"),
            "enum" => Some("enum"),
            "class" => Some("class"),
            _ => None,
        })
        .unwrap_or("class")
}

fn overridable(context: &Context<'_>) -> Vec<Offer> {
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
                    relevance: implements.then_some(super::relevance::ABSTRACT_METHOD),
                    name: named.text.clone(),
                    // Where offers are ordered by rank, first of the methods too.
                    rank: format!(
                        "{METHOD}{}{}",
                        if implements { "!" } else { "" },
                        named.text
                    ),
                    kind: super::OfferKind::Method,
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
fn accessors(context: &Context<'_>) -> Vec<Offer> {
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
                kind: super::OfferKind::Method,
                relevance: Some(1),
                declarations: vec![super::Proposed {
                    returns: Some(returns.clone()),
                    names: parameters.iter().map(|_| field.to_owned()).collect(),
                    parameters: Some(parameters),
                    shown: super::Shown {
                        kind: Some(super::ItemKind::Method),
                        description: Some(returns),
                        detail: Some(detail),
                        insert: Some(text),
                        // Sent unescaped, as jdtls sends it: it holds no `$`.
                        snippet: true,
                        no_import: true,
                        ..super::Shown::default()
                    },
                    ..super::Proposed::default()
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
fn overriding(
    context: &Context<'_>,
    kind: &str,
    owner: &Found<'_>,
    method: &Found<'_>,
) -> super::Proposed {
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
    super::Proposed {
        returns: Some(returns.clone()),
        shown: super::Shown {
            kind: Some(super::ItemKind::Method),
            description: Some(returns.clone()),
            detail: Some(format!("Override method in '{}'", owner.name.text)),
            // Documented with the method it overrides, as jdtls resolves it.
            documentation: snapshot.javadoc_summary_of(method),
            insert: Some(insert),
            snippet: true,
            ..super::Shown::default()
        },
        parameters: Some(written),
        names,
        deprecated: super::shown::deprecated(method.node),
        ..super::Proposed::default()
    }
}

/// With a prefix typed, the static members of the types the file imports
/// static members of: `asList` beside `import static java.util.Arrays.sort`.
fn statically_imported(context: &Context<'_>) -> Vec<Offer> {
    if context.prefix.is_empty() {
        return Vec::new();
    }
    let mut offers: Vec<Offer> = Vec::new();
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
            if offers.iter().any(|offer| offer.name == named.text) {
                continue;
            }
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
            let mut offer = member_offer(context, &owner, &found, group);
            // Named as jdtls names a member of a type the file imports
            // members of: qualified, its import added unless one covers it.
            let covered = imports(context.file).into_iter().any(|import| {
                import.is_static && (import.wildcard || import.last_segment() == named.text)
            });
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
fn import_offers(context: &Context<'_>) -> Vec<Offer> {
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
        return super::packages(snapshot, context.prefix);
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
                super::implicit_enum_methods(snapshot, &owner, None, &mut offers);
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
        super::packages(snapshot, &format!("{qualifier}.{}", context.prefix))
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
                kind: super::OfferKind::Type,
                ..Offer::default()
            });
        }
    }
    offers
}

/// The simple names of the types the file as written imports by name,
/// the import being typed counted only if the cursor is not at its end.
fn imported_already(context: &Context<'_>) -> Vec<String> {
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
fn package_types(snapshot: &Snapshot, package: &str) -> Vec<String> {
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
/// type the file names without an import (`java.lang`'s, its own package's,
/// an imported one) more, one of the JDK's internals less.
fn type_relevance(package: &str, named: bool, internal: bool) -> i32 {
    if package == "java.lang" {
        44
    } else if named {
        42
    } else if internal {
        39
    } else {
        41
    }
}

pub(super) fn is_internal_package(package: &str) -> bool {
    ["sun.", "com.sun.", "jdk."]
        .iter()
        .any(|prefix| package.starts_with(prefix))
        || package.contains(".internal")
}

#[cfg(test)]
mod tests {
    use super::holds_one_argument;

    #[test]
    fn one_written_argument_makes_the_call_the_enclosing_expression() {
        assert!(holds_one_argument("(1));"));
        assert!(holds_one_argument("name(c));"));
        assert!(holds_one_argument("(f(1, 2)), 3);"));
        assert!(!holds_one_argument("());"));
        assert!(!holds_one_argument("( ));"));
        assert!(!holds_one_argument("(1, 2));"));
        assert!(!holds_one_argument(";"));
    }
}
