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

mod arguments;
mod creation;
mod equality;
mod scope;

use arguments::*;
use creation::*;
use equality::*;
use scope::*;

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
    "return",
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
    let after = text_after(context).trim_start();
    // JLS 6.5.1: a name left of `.` before `(` is a type or an ambiguous
    // name. `Type.|(x);` is no valid call (15.12 needs a name after the
    // `.`): jdtls recovers it as the statement `Type`, of no known type.
    // Followed by anything else (`Type.|;`, `Type.|(x).m();`), nothing.
    if names_a_type && statement {
        return if parentheses_end_the_statement(after) {
            PostfixShape::Untyped
        } else {
            PostfixShape::None
        };
    }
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

/// `(…);`: one parenthesized group, then the `;` that ends the statement.
fn parentheses_end_the_statement(after: &str) -> bool {
    if !after.starts_with('(') {
        return false;
    }
    let mut depth = 0usize;
    for (at, character) in after.char_indices() {
        match character {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return after[at + 1..].trim_start().starts_with(';');
                }
            }
            _ => {}
        }
    }
    false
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
        // `Collections.<String>|name()`: the type arguments make it a call.
        let explicit = super::members::explicit_type_arguments(path, name);
        // `Shape.ar|(…)`: a call on a type's own name, which jdtls offers no
        // member types or implicit enum methods for, once a name is begun.
        // A value's members are the same whatever follows the name.
        let calling = !explicit.is_empty()
            || (!prefix.is_empty()
                && path.iter().rev().any(|node| {
                    node.kind == "method_invocation"
                        && node
                            .child("name")
                            .is_some_and(|called| called.start == name.start)
                }));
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
        // The right operand of `==` or `!=` is wanted as the type of the
        // left one, as a cast reads it; a left `null` wants nothing.
        let equality = access.and_then(|access| equality_right_operand(snapshot, file, path, access));
        let compared = equality.is_some();
        let (own, also_expected, parameter_name) = match (argument, equality) {
            (Some(wanted), _) => (
                wanted.own,
                wanted
                    .others
                    .iter()
                    .map(|other| other.written())
                    .collect::<Vec<_>>(),
                wanted.name,
            ),
            (None, Some(wanted)) => (wanted, Vec::new(), None),
            (None, None) => (
                access.and_then(|access| snapshot.expected_type_of(access, file)),
                Vec::new(),
                None,
            ),
        };
        let cast = cast_type.is_some() || (compared && own.is_some());
        let expected = own
            .map(|expected| expected.written())
            .or(cast_type)
            .or_else(|| (!compared).then(|| expected_from_text(file, path, receiver)).flatten());
        // `super.|` as a statement of its own, in a method: JDT weighs the
        // method of the same name the body is in (`computeRelevanceForSuper`).
        let overriding_statement = receiver.kind == "super"
            && path
                .iter()
                .rev()
                .nth(2)
                .is_some_and(|parent| parent.kind == "expression_statement");
        let overriding = overriding_statement.then(|| path.iter().rev().find(|node| node.kind == "method_declaration"))
        .flatten();
        let start = receiver_chain_start(path, receiver);
        // `take(c.|(1))`: jdtls reads the call as the expression the
        // template is written around.
        let call = holds_one_argument(text_after(context))
            .then(|| {
                super::templates::enclosing_call(context, start, super::in_recovered_body(path))
            })
            .flatten();
        // `value.|(arguments)` in a body jdtls recovers its parse of: a call.
        let arguments_follow = text_after(context)
            .trim_start_matches(|character: char| character.is_alphanumeric() || character == '_')
            .starts_with('(');
        let later_operand =
            arguments_follow && access.is_some_and(|access| is_a_later_operand(path, access));
        let methods_only = !explicit.is_empty()
            || (super::in_recovered_body(path)
            && !access.is_some_and(|access| whole_condition(path, access, receiver))
            && arguments_follow)
            || later_operand
            || call.as_ref().is_some_and(|call| call.methods_only);
        let mut offers = members(
            snapshot,
            file,
            receiver,
            prefix,
            super::Ask {
                calling,
                expected: expected.as_deref(),
                cast,
                type_arguments: &explicit,
                request: Some(&super::Request {
                    cursor: Position {
                        line: name.start.line,
                        column: name.start.column + prefix.encode_utf16().count() as u32,
                    },
                    also_expected: &also_expected,
                    parameter_name: parameter_name.as_deref(),
                    overriding: overriding.copied(),
                }),
            },
            methods_only,
        );
        // A type's name lists no field, `class` or member type there.
        if later_operand {
            offers.retain(|offer| offer.kind == super::OfferKind::Method);
        }
        // A value that is no name (`make().|`, `new T().|`, `(t).|`, `this.|`)
        // read as a member access: jdtls offers the keyword `new` (a
        // qualified instance creation) beside the members. Not for a call
        // (`make().n|()`), a name, a type or an array.
        if !methods_only
            && !calling
            && (matches!(
                receiver.kind.as_str(),
                "method_invocation"
                    | "object_creation_expression"
                    | "parenthesized_expression"
                    | "this"
            ) || is_qualified_this(receiver))
        {
            offers.extend(keywords(&["new"]).into_iter().filter_map(|mut offer| {
                if !offer.name.starts_with(*prefix) {
                    return None;
                }
                offer.shown.insert = Some(format!("{} ", offer.name));
                // A member of the list: it is ranked and cut with them.
                offer.member = true;
                Some(offer)
            }));
        }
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
        // No template where type arguments are written (`a.<T>|`).
        if continues || shape == PostfixShape::None || !explicit.is_empty() {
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
        } else if (super::names_a_value(snapshot, file, receiver)
            || names_a_type
            || overriding_statement)
            // `Collector.|findFirst(…)`, `Collector.|(…)`: jdtls reads a call
            // of the type's, whose receiver is no value to postfix.
            // `Type.|(x);` as a statement is the exception (see `postfix_shape`).
            && !(names_a_type
                && shape != PostfixShape::Untyped
                && text_after(context).starts_with(|next: char| next == '(' || next.is_alphanumeric() || next == '_' || next == '$'))
        {
            let written = if names_a_type || overriding_statement {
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
                        untyped: broken.is_some()
                            || overriding_statement
                            || shape == PostfixShape::Untyped,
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
    // A name begun in an argument is wanted as what the call's parameter
    // takes, in any of its overloads.
    let wanted_by_call: Vec<Type> = open_call(context)
        .map(|call| parameter_types(context, &call))
        .unwrap_or_default();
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
            .map(|mut value| {
                let wanted: Vec<Type> = expected
                    .iter()
                    .cloned()
                    .chain(wanted_by_call.iter().cloned())
                    .collect();
                value.weigh(context, &wanted);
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
        offers.extend(ranked_types(context, true));
    }
    if let Some(expected) = &expected {
        offers.extend(lambda_offer(context, expected));
        offers.push(expected_offer(context, expected));
    }
    // A name begun may be a package's: `foo|` offers `foo`.
    let own_package = snapshot.package(context.written);
    if !prefix.is_empty() && !only_values {
        offers.extend(
            super::packages(snapshot, prefix)
                .into_iter()
                .map(|mut offer| {
                    offer.rank = format!("{PACKAGE}{}", offer.name);
                    offer.shown = super::shown::package(&offer.name);
                    // The file's own package weighs a point more.
                    offer.relevance = Some(
                        super::relevance::BASE
                            + super::relevance::case(&offer.name, prefix)
                            + i32::from(own_package.as_deref() == Some(offer.name.as_str())),
                    );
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
        let in_a_loop = inside_a_loop(&context.path);
        // `continue` is a word of a loop's body only, as in jdtls.
        let words: Vec<&str> = words
            .iter()
            .copied()
            .filter(|word| in_a_loop || *word != "continue")
            .collect();
        offers.extend(keywords(&words).into_iter().map(|mut offer| {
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

/// `Outer.this`: a qualified `this`, which is a value, not a name.
fn is_qualified_this(receiver: &Syn) -> bool {
    receiver.kind == "field_access"
        && receiver
            .text
            .rsplit_once('.')
            .is_some_and(|(_, last)| last.trim() == "this")
}

/// Whether the cursor is in the body of a loop of its own method, lambda or
/// class: what `continue` needs.
fn inside_a_loop(path: &[&Syn]) -> bool {
    for node in path.iter().rev() {
        match node.kind.as_str() {
            "for_statement" | "enhanced_for_statement" | "while_statement" | "do_statement" => {
                return true;
            }
            "lambda_expression" | "method_declaration" | "constructor_declaration"
            | "class_body" | "static_initializer" | "initializer" => return false,
            _ => {}
        }
    }
    false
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
    // A prefix with a capital after its first letter reads as camel case
    // (`cOU` finds `Courier`, `gN` finds `getName`): the first letter's
    // case is no longer asked for.
    let camel_case = prefix.chars().skip(1).any(char::is_uppercase);
    if camel_case && crate::feature::query::camel_case_matches(prefix, &offer.name) {
        return true;
    }
    starts_with(&offer.name, prefix)
        && (is_a_type || camel_case || first_letter(&offer.name) == first_letter(prefix))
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

pub(super) fn is_internal_package(package: &str) -> bool {
    ["sun.", "com.sun.", "jdk."]
        .iter()
        .any(|prefix| package.starts_with(prefix))
        || package.contains(".internal")
}

/// JLS 14.9, 14.12, 14.13, 14.14.1, 14.11: `if (t.|())`, a member access
/// that is the whole condition of an `if`, `while`, `do` or `for`, or the
/// selector of a `switch`, also under `!` or parentheses. jdtls offers the
/// fields there too (JLS 15.11.1: a static field through a value). It
/// reads a call where the receiver is an array element (`ts[0].|()`) or
/// `this.f`, and where the access is one operand or argument of the
/// condition (`x && t.|()`).
fn whole_condition(path: &[&Syn], access: &Syn, receiver: &Syn) -> bool {
    if receiver.kind == "array_access"
        || (receiver.kind == "field_access"
            && receiver.child("object").is_some_and(|object| object.kind == "this"))
    {
        return false;
    }
    let Some(mut at) = path
        .iter()
        .rposition(|node| node.start == access.start && node.end == access.end && node.kind == access.kind)
    else {
        return false;
    };
    while at > 0 {
        let node = path[at];
        let parent = path[at - 1];
        if node.field.as_deref() == Some("condition")
            && matches!(
                parent.kind.as_str(),
                "if_statement"
                    | "while_statement"
                    | "do_statement"
                    | "for_statement"
                    | "switch_expression"
                    | "switch_statement"
            )
        {
            return true;
        }
        let negated = parent.kind == "unary_expression"
            && parent.child("operator").is_some_and(|operator| operator.kind == "!");
        if parent.kind != "parenthesized_expression" && !negated {
            return false;
        }
        at -= 1;
    }
    false
}

/// JLS 15.17 to 15.26, 15.12: whether `access` follows an operator or a
/// comma in its expression (the right operand of a binary operator or an
/// assignment, a branch of `?:`, a later argument or element). Where
/// arguments follow the name, jdtls lists only methods there. Parentheses
/// written inside the expression (`!(ok && t.|())`) end what stands before
/// them in it; those of an `if` or a `while` do not.
fn is_a_later_operand(path: &[&Syn], access: &Syn) -> bool {
    let Some(mut at) = path.iter().rposition(|node| {
        node.start == access.start && node.end == access.end && node.kind == access.kind
    }) else {
        return false;
    };
    let mut later = false;
    while at > 0 {
        let node = path[at];
        let parent = path[at - 1];
        let field = node.field.as_deref();
        match parent.kind.as_str() {
            "binary_expression" | "assignment_expression" => later |= field == Some("right"),
            "ternary_expression" => later |= field != Some("condition"),
            "argument_list" | "array_initializer" => {
                later |= parent
                    .children
                    .iter()
                    .take_while(|child| child.start != node.start)
                    .any(|child| child.kind == ",");
            }
            "parenthesized_expression" => {
                let of_a_statement = at > 1 && path[at - 2].kind.ends_with("_statement");
                if parent.field.as_deref() != Some("condition") || !of_a_statement {
                    later = false;
                }
            }
            "block" | "lambda_expression" | "class_body" => break,
            _ => {}
        }
        at -= 1;
    }
    later
}

#[cfg(test)]
mod tests {
    use super::{holds_one_argument, inside_a_loop, is_a_later_operand};
    use crate::language::Language;
    use crate::parser::{Position, Syn, syntax};

    fn path_at<'a>(tree: &'a Syn, marker: &str, text: &str) -> Vec<&'a Syn> {
        let offset = text.find(marker).unwrap();
        let line = text[..offset].matches('\n').count();
        let column = offset - text[..offset].rfind('\n').map_or(0, |at| at + 1);
        let at = Position { line: line as u32, column: column as u32 };
        crate::feature::semantic::path_to(tree, at)
    }

    #[test]
    fn continue_needs_a_loop_of_the_same_method() {
        let text = "class A {\n void a() {\n  while (true) { if (x) { c } }\n }\n void b() {\n  c\n }\n void d() {\n  for (;;) { Runnable r = () -> { c }; }\n }\n}\n";
        let tree = syntax(Language::Java).tree(text);
        assert!(inside_a_loop(&path_at(&tree, "c } }", text)));
        assert!(!inside_a_loop(&path_at(&tree, "c\n }\n void d", text)));
        assert!(!inside_a_loop(&path_at(&tree, "c }; }", text)));
    }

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

    #[test]
    fn a_later_operand_follows_an_operator_or_a_comma() {
        let later = |expression: &str| {
            let text = format!("class A {{\n void a() {{\n  {expression};\n }}\n}}\n");
            let tree = syntax(Language::Java).tree(&text);
            let path = path_at(&tree, "m()", &text);
            let call = path.iter().rev().find(|node| node.kind == "method_invocation");
            is_a_later_operand(&path, call.unwrap())
        };
        for expression in [
            "boolean f = ok || T.m()",
            "boolean f = ok || !T.m()",
            "boolean f = ok || (T.m())",
            "boolean f = ok && T.m() || ok",
            "boolean f = ok || T.m().equals(ok)",
            "boolean f = ok ? ok : T.m()",
            "ok = T.m()",
            "take(ok, T.m())",
            "Object[] o = {ok, T.m()}",
            "if (ok || T.m()) {}",
            "while (ok && T.m()) {}",
        ] {
            assert!(later(expression), "{expression}");
        }
        for expression in [
            "T.m()",
            "boolean f = T.m()",
            "boolean f = T.m() || ok",
            "boolean f = (ok && T.m())",
            "boolean f = !(ok && T.m())",
            "boolean f = take(T.m())",
            "if (T.m()) {}",
            "if (!(ok && T.m())) {}",
        ] {
            assert!(!later(expression), "{expression}");
        }
    }
}
