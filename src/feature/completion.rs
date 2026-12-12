//! What `textDocument/completion` offers.
//!
//! A half-typed name is a syntax error, so the file is read with the name
//! completed by a placeholder: the tree is then the tree of the program
//! the user is about to have, and the rest of the server reads it as
//! usual.

use std::sync::Arc;

mod java;
mod shown;
mod templates;

pub use shown::{ItemKind, Shown};

use crate::feature::features;
use crate::feature::semantic::{
    Bindings, FileView, Found, Snapshot, Type, is_identifier, is_type_declaration, members_of,
    package_of, path_to, type_of_node, types_of,
};
use crate::parser::{Position, Syn, syntax};

/// The name the file is read with in place of what is being typed.
const PROBE: &str = "javakProbe";

#[derive(Clone, Debug, Default)]
pub struct Offer {
    pub name: String,
    /// What a client sorts by: the server's order, not the alphabet.
    pub rank: String,
    /// What the name is, for the client's icon and jdtls's order.
    pub kind: OfferKind,
    /// Each declaration the name offers, an overload each: jdtls offers
    /// them one by one. Empty for a keyword, a package or a local.
    pub declarations: Vec<Proposed>,
    /// A member of the receiver before the `.` (`text.|`), which jdtls
    /// ranks by relevance alone.
    pub member: bool,
    /// The qualified name of the type offered, described once the list
    /// is cut ([`shown::describe_type`]).
    pub qualified: Option<String>,
    /// What an offer without declarations shows (a local, a keyword).
    pub shown: Shown,
    /// The constructors of the type named, not the type: one name offers
    /// both after `new`.
    pub constructs: bool,
    /// A postfix template (`a.var`), which jdtls lists after the
    /// receiver's members.
    pub postfix: bool,
    /// Its declarations listed in the order given (constructors, overrides),
    /// not by how many parameters each has.
    pub in_order: bool,
    /// Another name the offer is found by (`main` of the `public static
    /// void main(String[] args)` template).
    pub alias: Option<String>,
    /// JDT's relevance of the proposal (`CompletionProposal.getRelevance`),
    /// where it is known. Where every offer of a list but its templates
    /// has one, the list is ordered and its `sortText` written as jdtls
    /// does ([`proposals`]).
    pub relevance: Option<i32>,
}

/// One declaration a name offers.
#[derive(Clone, Debug, Default)]
pub struct Proposed {
    /// `(String text, int count)` of a method, as written.
    pub parameters: Option<Vec<String>>,
    /// The type a method returns or a field holds.
    pub returns: Option<String>,
    /// Whether the receiver's own type declares it, not a supertype.
    pub own: bool,
    pub is_static: bool,
    pub deprecated: bool,
    /// Where it is in its type, for jdtls's order of equal proposals.
    pub index: usize,
    /// What JDT adds to its relevance for where it is declared and how it
    /// is reached: its receiver's own type, an instance member through an
    /// instance.
    pub relevance: i32,
    /// The names of a method's parameters, for the arguments it writes.
    pub names: Vec<String>,
    pub shown: Shown,
}

/// JDT's relevance points (`RelevanceConstants`) a completion weighs.
pub(super) mod relevance {
    /// The name is spelled with the prefix's case.
    pub const CASE: i32 = 10;
    /// The name is the prefix.
    pub const EXACT_NAME: i32 = 4;
    /// An instance member through an instance.
    pub const NON_STATIC: i32 = 11;
    /// Of a type a cast's own is below or above (`(NodeList) x.|`).
    pub const EXPECTED_TYPE: i32 = 20;
    /// Of exactly the type the place wants (`int x = Units.|`).
    pub const EXACT_EXPECTED_TYPE: i32 = 30;
    /// What any proposal starts from: JDT's default, interesting, not
    /// restricted, resolved (`R_DEFAULT + R_INTERESTING + R_NON_RESTRICTED +
    /// R_RESOLVED`).
    pub const BASE: i32 = 39;
    /// Declared by the receiver's own type, not inherited.
    pub const NON_INHERITED: i32 = 2;
    /// What JDT adds to [`EXPECTED_TYPE`] where an `Object` is wanted and a
    /// class or array type that is not a type variable's is offered.
    pub const PLAIN_EXPECTED_TYPE: i32 = 5;
    /// A method returning nothing where a value is wanted.
    pub const VOID: i32 = -5;
    /// A method declaration implementing an abstract one.
    pub const ABSTRACT_METHOD: i32 = 20;
    /// A method declaration overriding an inherited one.
    pub const OVERRIDE: i32 = 3;

    /// What jdtls adds for a member named like the parameter an argument is
    /// passed to: 14 for the name (`getKey`, `isKey`, `key`) equal to it,
    /// 10 for one that starts with it, 4 for one equal but for the case
    /// (`Key`, `getkey`); a `get`/`is` prefix is dropped before a capital.
    pub fn name_against_parameter(name: &str, parameter: &str) -> i32 {
        if parameter.is_empty() {
            return 0;
        }
        let stripped = ["get", "is"].iter().find_map(|prefix| {
            let rest = name.strip_prefix(prefix)?;
            rest.chars().next().filter(|first| first.is_uppercase())?;
            let mut chars = rest.chars();
            let first = chars.next()?;
            Some(first.to_lowercase().chain(chars).collect::<String>())
        });
        let own = stripped.as_deref().unwrap_or(name);
        if own == parameter {
            return 14;
        }
        if own.starts_with(parameter) {
            return 10;
        }
        let lowered = |text: &str| text.to_lowercase();
        let bare = ["get", "is"]
            .iter()
            .find_map(|prefix| lowered(name).strip_prefix(prefix).map(str::to_owned));
        if lowered(name) == lowered(parameter)
            || bare.is_some_and(|bare| bare == lowered(parameter))
        {
            return 4;
        }
        0
    }

    /// What JDT adds for how `name` is spelled against `prefix`: the case
    /// (nothing typed matches any), and the whole name.
    pub fn case(name: &str, prefix: &str) -> i32 {
        if name == prefix && !prefix.is_empty() {
            CASE + EXACT_NAME
        } else if name.starts_with(prefix) {
            CASE
        } else {
            0
        }
    }
}

/// What jdtls's sort text is made of (JDT UI's `computeRelevance`): the
/// proposal's relevance, sixteen times, and a little more by its kind.
fn jdt_sort_value(relevance: i32, shown: Option<ItemKind>, kind: OfferKind) -> i32 {
    let bonus = match shown {
        Some(ItemKind::Keyword) => 2,
        Some(ItemKind::Class | ItemKind::Interface | ItemKind::Enum | ItemKind::Struct) => 3,
        Some(ItemKind::Method | ItemKind::Constructor) => 4,
        Some(ItemKind::Field | ItemKind::Constant | ItemKind::EnumMember) => 5,
        Some(ItemKind::Variable) => 6,
        Some(ItemKind::Module) => 0,
        Some(ItemKind::Snippet | ItemKind::Text) => 3,
        None => match kind {
            OfferKind::Keyword => 2,
            OfferKind::Type => 3,
            OfferKind::Method => 4,
            OfferKind::Field => 5,
            OfferKind::Local => 6,
            OfferKind::Package => 0,
        },
    };
    relevance * 16 + bonus
}

/// jdtls's sort text of a sort value: the higher, the earlier.
fn jdt_sort_text(value: i32) -> String {
    format!("{:09}", 999_999_999 - i64::from(value.max(0)))
}

/// How many proposals jdtls answers at most
/// (`java.completion.maxResults`).
pub const MAX_PROPOSALS: usize = 50;

/// One completion item, as jdtls offers it: an overload each.
#[derive(Clone, Debug)]
pub struct Proposal {
    pub name: String,
    /// `append`, `length`, `class`.
    pub label: String,
    /// `(String str)` after a method's label.
    pub label_detail: Option<String>,
    pub kind: OfferKind,
    /// What a client sorts by: the server's order.
    pub sort: String,
    pub names: Vec<String>,
    pub qualified: Option<String>,
    pub shown: Shown,
}

/// The offers as jdtls's proposals: each overload of a name on its own,
/// a receiver's members in jdtls's order — by relevance, then kind, then
/// name (a longer name before its prefix, as JDT compares), then fewer
/// parameters, then the last declared first — the other offers in their
/// own order; the first [`MAX_PROPOSALS`] of them, and whether some were
/// left out.
pub fn proposals(offers: Vec<Offer>, prefix: &str) -> (Vec<Proposal>, bool) {
    struct Ranked {
        proposal: Proposal,
        member: bool,
        relevance: i32,
        parameters: usize,
        index: usize,
        order: usize,
        /// What JDT compares names by ([`completion_of`]).
        completion: String,
        /// Listed in the order it is offered ([`Offer::in_order`]).
        in_order: bool,
        postfix: bool,
        /// jdtls's sort value, where the offer's relevance is known.
        jdt: Option<i32>,
        /// A template: jdtls lists them after the rest, uncounted.
        template: bool,
    }
    // How overloads of one name stand: jdtls ranks them alike, and they are
    // read in the order of what their labels write (`abs(double a)` before
    // `abs(int a)`).
    let overload_order = |left: &Ranked, right: &Ranked| -> std::cmp::Ordering {
        let label = |ranked: &Ranked| ranked.proposal.label_detail.clone().unwrap_or_default();
        label(left)
            .cmp(&label(right))
            .then(left.parameters.cmp(&right.parameters))
            .then(right.index.cmp(&left.index))
    };
    let mut ranked = Vec::new();
    for (order, offer) in offers.into_iter().enumerate() {
        let mut relevance = 0;
        // Nothing typed matches every name's case, as JDT reads it.
        if offer.name.starts_with(prefix) {
            relevance += relevance::CASE;
        }
        if offer.name == prefix {
            relevance += relevance::EXACT_NAME;
        }
        let declarations = if offer.declarations.is_empty() {
            vec![Proposed::default()]
        } else {
            offer.declarations.clone()
        };
        for proposed in declarations {
            let mut shown = if proposed.shown.kind.is_some() {
                proposed.shown.clone()
            } else {
                offer.shown.clone()
            };
            if shown.description.is_none() {
                shown.description.clone_from(&proposed.returns);
            }
            shown.deprecated |= proposed.deprecated;
            let proposal = Proposal {
                name: offer.name.clone(),
                label: offer.name.clone(),
                label_detail: proposed
                    .parameters
                    .as_ref()
                    .map(|parameters| format!("({})", parameters.join(", "))),
                kind: offer.kind,
                sort: offer.rank.clone(),
                names: proposed.names.clone(),
                qualified: offer.qualified.clone(),
                shown,
            };
            let shown_kind = proposal.shown.kind;
            ranked.push(Ranked {
                completion: completion_of(&proposal),
                proposal,
                member: offer.member,
                relevance: relevance + proposed.relevance,
                parameters: proposed.parameters.as_ref().map_or(0, Vec::len),
                index: proposed.index,
                order,
                in_order: offer.in_order,
                postfix: offer.postfix,
                jdt: offer
                    .relevance
                    .map(|relevance| jdt_sort_value(relevance, shown_kind, offer.kind)),
                template: shown_kind == Some(ItemKind::Snippet),
            });
        }
    }
    if !ranked.is_empty()
        && ranked
            .iter()
            .all(|ranked| ranked.template || ranked.jdt.is_some())
    {
        return jdt_ordered(ranked, |ranked| {
            (
                ranked.template,
                ranked.jdt,
                ranked.order,
                ranked.proposal,
                ranked.completion,
            )
        });
    }
    // A postfix template goes after the receiver's members, which keep
    // jdtls's order.
    let (mut postfix, mut ranked): (Vec<Ranked>, Vec<Ranked>) =
        ranked.into_iter().partition(|ranked| ranked.postfix);
    let members = !ranked.is_empty() && ranked.iter().all(|ranked| ranked.member);
    if members {
        ranked.sort_by(|left, right| {
            right
                .relevance
                .cmp(&left.relevance)
                .then(left.proposal.kind.cmp(&right.proposal.kind))
                .then_with(|| left.completion.cmp(&right.completion))
                .then_with(|| overload_order(left, right))
        });
    } else {
        ranked.sort_by(|left, right| {
            let overloads = if left.in_order && right.in_order {
                left.index.cmp(&right.index)
            } else {
                overload_order(left, right)
            };
            // The constructors of types of one name, ranked alike, mix
            // by their labels, then their types.
            let constructors =
                |ranked: &Ranked| ranked.proposal.shown.kind == Some(ItemKind::Constructor);
            let offered = if constructors(left)
                && constructors(right)
                && left.proposal.name == right.proposal.name
            {
                overload_order(left, right)
                    .then_with(|| left.proposal.shown.detail.cmp(&right.proposal.shown.detail))
            } else {
                left.order.cmp(&right.order).then(overloads)
            };
            left.proposal.sort.cmp(&right.proposal.sort).then(offered)
        });
    }
    postfix.sort_by(|left, right| left.proposal.sort.cmp(&right.proposal.sort));
    // The templates come after the members, uncounted, as jdtls lists them:
    // a snippet is none of the 50, wherever it ranks.
    let counted = ranked
        .iter()
        .filter(|ranked| members || !ranked.template)
        .count();
    let incomplete = counted > MAX_PROPOSALS;
    let mut kept = 0;
    ranked.retain(|ranked| {
        if !members && ranked.template {
            return true;
        }
        kept += 1;
        kept <= MAX_PROPOSALS
    });
    ranked.extend(postfix);
    // A receiver's members are sorted as jdtls sorts them, by the value of
    // their relevance, so that equal ones tie as they do there (the client
    // then orders them by label); the templates after them.
    let proposals = ranked
        .into_iter()
        .enumerate()
        .map(|(position, ranked)| Proposal {
            sort: if members && ranked.postfix {
                jdt_sort_text(0)
            } else if members {
                jdt_sort_text(jdt_sort_value(
                    relevance::BASE + ranked.relevance,
                    ranked.proposal.shown.kind,
                    ranked.proposal.kind,
                ))
            } else {
                // The client keeps the server's order.
                format!("{position:04}")
            },
            ..ranked.proposal
        })
        .collect();
    (proposals, incomplete)
}

/// Proposals in jdtls's order, where JDT's relevance of each is known: by
/// sort value, then by qualified name as JDT compares names; the first
/// [`MAX_PROPOSALS`] of them, then the templates in the order offered,
/// which jdtls lists after the rest and does not count. Each says its
/// sort value as jdtls writes it.
fn jdt_ordered<R>(
    ranked: Vec<R>,
    parts: impl Fn(R) -> (bool, Option<i32>, usize, Proposal, String),
) -> (Vec<Proposal>, bool) {
    // Each with the name it is compared by: its qualified name, else what
    // it inserts.
    let parts: Vec<_> = ranked
        .into_iter()
        .map(parts)
        .map(|(template, value, order, proposal, completion)| {
            let name = proposal.qualified.clone().unwrap_or(completion);
            (template, value, order, proposal, name)
        })
        .collect();
    // A template JDT ranks (a statement's, its key begun) goes among the
    // rest.
    let (mut templates, mut rest): (Vec<_>, Vec<_>) = parts
        .into_iter()
        .partition(|part| part.0 && part.1.is_none());
    rest.sort_by(|left, right| {
        right
            .1
            .cmp(&left.1)
            .then_with(|| jdt_name_order(&left.4, &right.4))
            .then(left.2.cmp(&right.2))
    });
    templates.sort_by_key(|part| part.2);
    let incomplete = rest.len() > MAX_PROPOSALS;
    let proposals = rest
        .into_iter()
        .take(MAX_PROPOSALS)
        .chain(templates)
        .map(|(_, value, _, proposal, _)| Proposal {
            sort: jdt_sort_text(value.unwrap_or(0)),
            ..proposal
        })
        .collect();
    (proposals, incomplete)
}

/// What JDT compares a proposal by: the name, a longer one before its
/// prefix (`notifyAll` before `notify`, `hasHeaderWithValue` before
/// `hasHeader`).
fn completion_of(proposal: &Proposal) -> String {
    proposal.name.clone()
}

/// How JDT orders two names of equal relevance and kind: character by
/// character, a name that runs on past the other's end first
/// (`compareUnsigned` before `compare`).
fn jdt_name_order(left: &str, right: &str) -> std::cmp::Ordering {
    let mut right_characters = right.chars();
    for character in left.chars() {
        let Some(other) = right_characters.next() else {
            return std::cmp::Ordering::Less;
        };
        match character.cmp(&other) {
            std::cmp::Ordering::Equal => {}
            unequal => return unequal,
        }
    }
    // `left` ended: equal if `right` did too, else `right` runs on, first.
    if right_characters.next().is_some() {
        std::cmp::Ordering::Greater
    } else {
        std::cmp::Ordering::Equal
    }
}

/// What a name offered is, in the order jdtls ranks kinds that are
/// equally relevant (JDT's `CompletionProposal` kinds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum OfferKind {
    Field,
    Keyword,
    Local,
    #[default]
    Method,
    Package,
    Type,
}

/// What to offer at `at`, in the order to offer it.
pub fn offers(
    snapshot: &Snapshot,
    file: &FileView,
    at: Position,
    implied_package: Option<&str>,
) -> Vec<Offer> {
    gather(snapshot, file, at, implied_package)
        .map(|(_, offers)| offers)
        .unwrap_or_default()
}

/// A Java file's completion items at `at`, as jdtls answers them: its
/// proposals ([`proposals`]), each described as jdtls shows it, and
/// whether some were left out.
pub fn items(
    snapshot: &Snapshot,
    file: &FileView,
    at: Position,
    implied_package: Option<&str>,
) -> (Vec<Proposal>, bool) {
    let prefix = typed_prefix(&file.text, at);
    if features(file.language).offers_jdt_completion_extras()
        && let Some(stub) = javadoc_stub(file, at)
    {
        return (vec![stub], false);
    }
    let Some((world, offers)) = gather(snapshot, file, at, implied_package) else {
        return (Vec::new(), false);
    };
    let (mut proposals, incomplete) = proposals(offers, &prefix);
    let probe_file = world
        .file(&file.uri)
        .expect("the probed file is in the world");
    let site = Site::at(file, at);
    for proposal in &mut proposals {
        describe(&world, probe_file, at, proposal, &site);
    }
    (proposals, incomplete)
}

/// What the text around the cursor decides of what an item writes.
struct Site {
    /// The cursor stands before a declaration (`|List<String> names = …`),
    /// which jdtls reads as the type being completed: a method writes its
    /// name alone.
    bare: bool,
    /// Where the call statement the name begins ends, past its `;`
    /// (`currentElement().a|(node);`): jdtls replaces all of it, though the
    /// parentheses are written already.
    call_ends: Option<Position>,
}

impl Site {
    fn at(file: &FileView, at: Position) -> Self {
        let line = file.text.lines().nth(at.line as usize).unwrap_or_default();
        let units: Vec<u16> = line.encode_utf16().collect();
        let split = (at.column as usize).min(units.len());
        let after = String::from_utf16_lossy(&units[split..]);
        // `settings().n|(key)`: the call's parentheses are written already.
        let rest_of_name = after
            .trim_start_matches(|character: char| character.is_alphanumeric() || character == '_');
        let call_ends = if features(file.language).offers_jdt_completion_extras() {
            rewritten_call_statement(file, at)
        } else {
            None
        };
        let written = rest_of_name.starts_with('(')
            && call_ends.is_none()
            && !writes_a_call_anyway(file, at, &units[..split]);
        Self {
            bare: starts_a_declaration(&after) || written,
            call_ends,
        }
    }
}

/// Where the call statement `receiver.name(…);` ends, `name` being the word
/// the cursor is in, when jdtls rewrites the whole of it: it writes the
/// arguments and replaces the call up to its `;`, though the parentheses
/// are written already.
///
/// JDT reads the statement from its start as a member access when the
/// receiver is an expression (`currentElement().`, `new X().`, `this.`,
/// `(x).`, a literal), wherever the statement stands, and, when the
/// receiver is a plain name (`node.`, `Math.`, `System.out.`), only in a
/// body it recovers its parse of ([`in_recovered_body`]). A call that is
/// not the whole statement (`a(x).b();`, `y = a(x);`, `f(a(x))`) or has no
/// `;` right after its `)` is read as written, as is a call whose `;` is
/// missing.
fn rewritten_call_statement(file: &FileView, at: Position) -> Option<Position> {
    let path = path_to(&file.tree, at);
    let index = path.iter().rposition(|node| {
        node.kind == "method_invocation"
            && node.child("object").is_some()
            && node
                .child("name")
                .is_some_and(|name| name.start < name.end && name.covers(at))
    })?;
    let call = path[index];
    let statement = path[..index]
        .last()
        .filter(|parent| parent.kind == "expression_statement")?;
    if statement.end <= call.end || !statement.text.ends_with(';') {
        return None;
    }
    let receiver = call.child("object")?;
    fn plain_name(node: &Syn) -> bool {
        match node.kind.as_str() {
            "identifier" | "type_identifier" | "super" => true,
            "field_access" | "scoped_identifier" => node
                .child("object")
                .or_else(|| node.child("scope"))
                .is_some_and(plain_name),
            _ => false,
        }
    }
    (!plain_name(receiver) || in_recovered_body(&path[..index])).then_some(statement.end)
}

/// Where jdtls writes a method's arguments though `(` follows the name: a
/// call that starts a statement, in a body JDT recovers its parse of
/// (`if`, `else`, `while`, `for`, `synchronized`, `switch`, a lambda), not
/// in a `try`, a `do`, a plain block or the method's own.
fn writes_a_call_anyway(file: &FileView, at: Position, before: &[u16]) -> bool {
    if !features(file.language).offers_jdt_completion_extras() {
        return false;
    }
    let before = String::from_utf16_lossy(before);
    let started = before.trim_start();
    if !started.contains('.')
        || !started.chars().all(|character| {
            character.is_alphanumeric() || matches!(character, '_' | '$' | '.' | '(' | ')')
        })
    {
        return false;
    }
    // `take(c.|(1))`: the argument of a call is no call that starts a
    // statement, whatever body it is in.
    let mut open = 0usize;
    for character in started.chars() {
        match character {
            '(' => open += 1,
            ')' => open = open.saturating_sub(1),
            _ => {}
        }
    }
    open == 0 && in_recovered_body(&path_to(&file.tree, at))
}

/// Whether the node at the end of `path` stands in a body JDT recovers its
/// parse of (`if`, `else`, `while`, `synchronized`, `switch`, a lambda's
/// block, a `for` with a condition, an update or an expression to start
/// with), not in a `try`, a `do`, an enhanced `for`, a `for` that declares
/// its variable and has no more, a plain block or the method's own. There
/// a name followed by `(` is read as a call.
pub(super) fn in_recovered_body(path: &[&Syn]) -> bool {
    for node in path.iter().rev() {
        match node.kind.as_str() {
            "if_statement"
            | "while_statement"
            | "synchronized_statement"
            | "switch_expression"
            | "switch_statement"
            | "switch_block"
            | "lambda_expression" => return true,
            "for_statement"
                if node.child("condition").is_some()
                    || node.child("update").is_some()
                    || node.children.iter().any(|child| {
                        child.field.as_deref() == Some("init")
                            && child.kind != "local_variable_declaration"
                    }) =>
            {
                return true;
            }
            "method_declaration" | "constructor_declaration" | "class_body" => return false,
            _ => {}
        }
    }
    false
}

/// Whether `text` starts with `Type name =` or `Type name;`: a type,
/// with its type arguments and dimensions, then a name.
pub(super) fn starts_a_declaration(text: &str) -> bool {
    let mut rest = text;
    let name_length = |text: &str| {
        text.find(|character: char| !(is_name_character(character) || character == '.'))
            .unwrap_or(text.len())
    };
    let length = name_length(rest);
    if length == 0
        || !rest.starts_with(|character: char| character.is_alphabetic() || character == '_')
    {
        return false;
    }
    rest = &rest[length..];
    if rest.starts_with('<') {
        let mut depth = 0;
        let mut end = None;
        for (index, character) in rest.char_indices() {
            match character {
                '<' => depth += 1,
                '>' => {
                    depth -= 1;
                    if depth == 0 {
                        end = Some(index + 1);
                        break;
                    }
                }
                _ => {}
            }
        }
        let Some(end) = end else { return false };
        rest = &rest[end..];
    }
    while let Some(after) = rest.strip_prefix("[]") {
        rest = after;
    }
    let trimmed = rest.trim_start();
    if trimmed.len() == rest.len() {
        return false;
    }
    let length = name_length(trimmed);
    length > 0 && trimmed[length..].trim_start().starts_with(['=', ';'])
}

/// Fills in what `proposal` shows and writes: a type from its declaration
/// ([`shown::describe_type`]), the kind of the rest from what it is, and
/// the text it inserts.
fn describe(world: &Snapshot, file: &FileView, at: Position, proposal: &mut Proposal, site: &Site) {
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
            described.import.clone()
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
fn in_declarations(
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
fn gather(
    snapshot: &Snapshot,
    file: &FileView,
    at: Position,
    implied_package: Option<&str>,
) -> Option<(Snapshot, Vec<Offer>)> {
    let prefix = typed_prefix(&file.text, at);
    if in_comment_or_string(&file.text, at) {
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
fn contextual(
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
            .function_names(prefix, file)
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

/// In a `package` or `import` declaration, the dotted name written up to
/// the cursor: `com.dem` of `import com.dem|`.
fn dotted_prefix(path: &[&Syn], prefix: &str) -> Option<String> {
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
fn starts_a_member(path: &[&Syn], name: &Syn) -> bool {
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
fn keywords(file: &FileView, path: &[&Syn]) -> Vec<Offer> {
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
fn receiver_of<'a>(path: &[&'a Syn], name: &Syn) -> Option<&'a Syn> {
    let parent = path.iter().rev().find(|node| {
        node.children
            .iter()
            .any(|child| child.start == name.start && child.kind == name.kind)
    })?;
    let at = parent
        .children
        .iter()
        .position(|child| child.start == name.start && child.kind == name.kind)?;
    if at < 2 || parent.children[at - 1].kind != "." {
        return None;
    }
    Some(&parent.children[at - 2])
}

/// The type a receiver has. A receiver written next to a name the parser
/// could not place is read as a type name rather than as a variable, so a
/// name in scope is looked up before the expression rules are tried; a
/// dotted name is a member of the type its qualifier names.
fn type_of_receiver(snapshot: &Snapshot, file: &FileView, receiver: &Syn) -> Option<Type> {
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
fn is_dotted_name(node: &Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "scoped_type_identifier" | "scoped_identifier"
    )
}

/// Whether a value of type `returns` is a supertype or a subtype of the
/// `cast` type: what JDT ranks first for `(NodeList) expression.|`, where
/// the value may be narrowed or widened.
fn castable(snapshot: &Snapshot, from: &FileView, cast: &str, returns: &str) -> bool {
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
fn widens_to(lower: &str, upper: &str) -> bool {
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
fn below_type(snapshot: &Snapshot, from: &FileView, lower: &str, upper: &str) -> bool {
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
fn members(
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
            },
        );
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
        // as well where arguments follow (`Validate.|(ok)`).
        if features(file.language).offers_jdt_completion_extras() {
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
fn names_a_raw_type(snapshot: &Snapshot, file: &FileView, receiver: &Syn) -> bool {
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
fn erased(text: &str) -> String {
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
fn erase_raw_members(snapshot: &Snapshot, file: &FileView, offers: &mut [Offer]) {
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
fn members_of_unimported(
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
fn bound_of<'a>(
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
fn is_package(snapshot: &Snapshot, name: &str) -> bool {
    // `java` is one, though it holds only packages.
    snapshot.package_exists(name)
}

/// The types a package declares, by name.
fn types_in_package(snapshot: &Snapshot, package: &str, prefix: &str) -> Vec<Offer> {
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
fn names_a_value(snapshot: &Snapshot, file: &FileView, receiver: &Syn) -> bool {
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
fn names_a_type(snapshot: &Snapshot, file: &FileView, receiver: &Syn) -> bool {
    !names_a_value(snapshot, file, receiver)
        && is_identifier(receiver)
        && snapshot.type_named(receiver.text.trim(), file).is_some()
}

/// How a member completion ranks and filters what it offers.
#[derive(Clone, Copy, Default)]
struct Ask<'a> {
    /// Only methods are kept: the name is followed by `(`.
    calling: bool,
    /// The type the completed expression is expected to have.
    expected: Option<&'a str>,
    /// The completion is the operand of a cast.
    cast: bool,
    request: Option<&'a Request<'a>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Wanted {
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
}

/// Whether a method takes a parameter that carries an annotation.
fn has_annotated_parameter(method: &Syn) -> bool {
    crate::feature::semantic::parameters_of(method)
        .into_iter()
        .any(|parameter| {
            parameter.first("modifiers").is_some_and(|modifiers| {
                modifiers
                    .children
                    .iter()
                    .any(|child| child.kind.ends_with("annotation"))
            })
        })
}

/// The UTF-16 offset of a position in `text`.
fn utf16_offset(text: &str, at: Position) -> usize {
    let mut offset = 0;
    for (index, line) in text.split_inclusive('\n').enumerate() {
        if index == at.line as usize {
            return offset + (at.column as usize).min(line.encode_utf16().count());
        }
        offset += line.encode_utf16().count();
    }
    offset
}

/// The members of a type and its supertypes that this file may name,
/// nearest first and in source order.
///
/// `at` is where an instance is written for [`Wanted::Instance`]: in Java,
/// every value has `Object`'s methods, its protected ones only inside the
/// value's own type, as jdtls offers them. `calling` keeps methods
/// only.
fn visible(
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
    // Every value is an `Object`, written or not.
    if java
        && !owners.iter().any(|owner| owner.name.text == "Object")
        && let Some(object) = snapshot.type_named("Object", from)
    {
        owners.push(object);
    }
    // An enum's type is `Enum`'s subtype, though no `extends` says so: its
    // static `valueOf(Class, String)` is the enum's too.
    let an_enum = features(from.language).offers_jdt_completion_extras()
        && of.node.kind == "enum_declaration";
    if an_enum
        && wanted == Wanted::Static
        && let Some(base) = snapshot.type_named("java.lang.Enum", from)
    {
        owners.insert(1, base);
    }
    for (depth, type_of) in owners.into_iter().enumerate() {
        let members = members_of(type_of.node);
        for (index, (member, named)) in members.iter().enumerate() {
            let is_static = member.text.contains("static") || member.kind == "enum_constant";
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
            let offered = match wanted {
                Wanted::Static => is_static,
                Wanted::Instance => member.kind != "enum_constant",
                Wanted::Everything => true,
                // A call on a value takes methods only; on a type's own name
                // jdtls offers its constants too (`Pattern.c|(…)`).
            } && (!calling
                || via_super
                || wanted == Wanted::Static
                || member.kind == "method_declaration");
            let object_method = object_of_interface && !says("private");
            if !offered || !(object_method || reachable(snapshot, from, &type_of, member)) {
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
                && has_annotated_parameter(member)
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
            let parameters: Option<Vec<String>> = is_method.then(|| {
                crate::feature::semantic::parameters(member, &type_of.bindings)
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
            let (shown, names) = match &parameters {
                Some(_) if accessor => (shown::accessor(snapshot, &type_of, &found), Vec::new()),
                Some(written) => shown::method(snapshot, &type_of, &found, written),
                None => (shown::field(snapshot, from, &type_of, &found), Vec::new()),
            };
            let proposed = Proposed {
                names,
                shown,
                parameters,
                returns: snapshot.return_written(&found).or_else(|| {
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
                    && member.kind != "constant_declaration"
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
                // Everything but a void method is an `Object`; JDT weighs a
                // type that names no type variable a little more.
                proposed.relevance += relevance::EXPECTED_TYPE
                    + if names_a_plain_type(&type_of, member) {
                        relevance::PLAIN_EXPECTED_TYPE
                    } else {
                        0
                    };
            } else if java
                && !cast
                && let Some(expected) = expected
                && let Some(returns) = proposed.returns.as_deref()
                && below_type(snapshot, from, returns, expected)
            {
                // A subtype of what the place wants (`Node node = x.|`
                // for a `Document`), weighed as JDT weighs a type that
                // is not a type variable's.
                proposed.relevance += relevance::EXPECTED_TYPE
                    + if names_a_plain_type(&type_of, member) {
                        relevance::PLAIN_EXPECTED_TYPE
                    } else {
                        0
                    };
            } else if java
                && !cast
                && let Some(expected) = expected
                && let Some(returns) = proposed.returns.as_deref()
                && widens_to(returns, expected)
            {
                // A primitive that converts to the wanted one without a
                // cast (`double d = x.hashCode()`).
                proposed.relevance += relevance::EXPECTED_TYPE;
            } else if cast
                && let Some(expected) = expected
                && let Some(returns) = proposed.returns.as_deref()
                && castable(snapshot, from, expected, returns)
            {
                proposed.relevance += relevance::EXPECTED_TYPE;
            }
            if let Some(parameter) = request.and_then(|request| request.parameter_name) {
                proposed.relevance += relevance::name_against_parameter(&named.text, parameter);
            }
            // Where a value is wanted, JDT ranks a method returning none
            // lower.
            if java
                && expected.is_some()
                && is_method
                && proposed.returns.as_deref() == Some("void")
            {
                proposed.relevance += relevance::VOID;
            }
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
    if an_enum && wanted == Wanted::Static && !calling {
        implicit_enum_methods(snapshot, of, expected, &mut offers);
    }
    offers
}

/// A type and its supertypes in the order JDT's completion visits them: a
/// type, the interfaces it lists with theirs, then its superclass. A method
/// both a superclass and an interface of the receiver declare is the
/// interface's, as the first one found stands for the rest.
fn jdt_hierarchy<'a>(snapshot: &'a Snapshot, of: &Found<'a>) -> Vec<Found<'a>> {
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
fn names_a_plain_type(owner: &Found<'_>, member: &Syn) -> bool {
    const PRIMITIVES: [&str; 8] = [
        "boolean", "byte", "char", "short", "int", "long", "float", "double",
    ];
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
fn implicit_enum_methods(
    snapshot: &Snapshot,
    of: &Found<'_>,
    expected: Option<&str>,
    offers: &mut Vec<Offer>,
) {
    let name = of.name.text.as_str();
    let methods = [
        (
            "valueOf",
            vec!["String arg0".to_owned()],
            vec!["arg0".to_owned()],
            name.to_owned(),
        ),
        ("values", Vec::new(), Vec::new(), format!("{name}[]")),
    ];
    let declared = members_of(of.node)
        .into_iter()
        .map(|(_, named)| named.text.clone())
        .collect::<Vec<_>>();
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
            } else {
                relevance::NON_INHERITED
            },
            returns: Some(returns),
            own: true,
            is_static: true,
            index: usize::MAX,
            ..Proposed::default()
        };
        if declared.iter().any(|known| known == method) {
            continue;
        }
        // Beside `Enum`'s `valueOf(Class, String)`, an overload of it.
        match offers
            .iter_mut()
            .find(|offer| offer.name == method && offer.kind == OfferKind::Method)
        {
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
fn reachable(snapshot: &Snapshot, from: &FileView, owner: &Found<'_>, member: &Syn) -> bool {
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
    if says("public") || features(owner.file.language).public_by_default(owner.node) {
        return true;
    }
    same_package
}

/// Whether a type `from` declares extends `owner`: a protected member is
/// theirs to name.
fn inherits_from(snapshot: &Snapshot, from: &FileView, owner: &Found<'_>) -> bool {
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
fn switch_constants(snapshot: &Snapshot, file: &FileView, at: Position) -> Vec<Offer> {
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
fn annotation_elements(snapshot: &Snapshot, file: &FileView, path: &[&Syn]) -> Vec<Offer> {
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
fn packages(snapshot: &Snapshot, prefix: &str) -> Vec<Offer> {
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
fn types_matching_prefix(snapshot: &Snapshot, prefix: &str) -> Vec<Offer> {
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
fn scope(snapshot: &Snapshot, file: &FileView, at: Position) -> Vec<Offer> {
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

fn enclosing_kind<'a>(path: &[&'a Syn], kind: &str) -> Option<&'a Syn> {
    path.iter().rev().find(|node| node.kind == kind).copied()
}

/// The identifier characters written just before the cursor.
pub fn typed_prefix(text: &str, at: Position) -> String {
    let Some(line) = text.lines().nth(at.line as usize) else {
        return String::new();
    };
    let characters: Vec<char> = line.chars().collect();
    let column = (at.column as usize).min(characters.len());
    let start = characters[..column]
        .iter()
        .rposition(|character| !is_name_character(*character))
        .map_or(0, |boundary| boundary + 1);
    characters[start..column].iter().collect()
}

fn is_name_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == '$'
}

/// The file with the name being typed completed by the placeholder.
fn probe(text: &str, at: Position, prefix: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    while lines.len() <= at.line as usize {
        lines.push(String::new());
    }
    let line = &mut lines[at.line as usize];
    let characters: Vec<char> = line.chars().collect();
    let column = (at.column as usize).min(characters.len());
    let start = column - prefix.chars().count();
    let before: String = characters[..start].iter().collect();
    // The cursor may sit inside a word: the rest of a name is the name
    // being replaced (`A|rrays.equals(…)`), a keyword stays where it is
    // (`|package com.demo;`).
    let rest = characters[column..]
        .iter()
        .take_while(|character| is_name_character(**character))
        .count();
    let word: String = characters[column..column + rest].iter().collect();
    let (skipped, separator) = if rest == 0 {
        (0, "")
    } else if JAVA_KEYWORDS.contains(&word.as_str()) {
        (0, " ")
    } else {
        (rest, "")
    };
    let after: String = characters[column + skipped..].iter().collect();
    *line = format!("{before}{PROBE}{separator}{after}");
    lines.join("\n") + "\n"
}

/// The words a name cannot be, so a cursor right before one is not in a
/// name.
const JAVA_KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "try",
    "void",
    "volatile",
    "while",
    "true",
    "false",
    "null",
    "var",
    "record",
    "sealed",
    "non",
    "permits",
    "yield",
    "fun",
    "val",
    "object",
    "companion",
    "data",
    "when",
    "is",
    "in",
    "as",
    "typealias",
    "override",
    "open",
    "internal",
    "lateinit",
    "suspend",
    "inline",
];

/// Where the placeholder ended up.
fn probe_node(tree: &Syn) -> Option<&Syn> {
    tree.walk()
        .into_iter()
        .find(|node| is_identifier(node) && node.text == PROBE)
}

/// Whether the cursor is in a comment or in a string: nothing is offered
/// in text.
fn in_comment_or_string(text: &str, at: Position) -> bool {
    let Some(line) = text.lines().nth(at.line as usize) else {
        return false;
    };
    let before: String = line.chars().take(at.column as usize).collect();
    if let Some(comment) = before.find("//") {
        let _ = comment;
        return true;
    }
    // A text block's `"""` opens and closes, whatever lines lie between.
    let offset: usize = text
        .lines()
        .take(at.line as usize)
        .map(|earlier| earlier.len() + 1)
        .sum::<usize>()
        + before.len();
    let written = text.get(..offset.min(text.len())).unwrap_or(text);
    if written.matches("\"\"\"").count() % 2 == 1 {
        return true;
    }
    let quotes = before.matches('"').count() - 3 * before.matches("\"\"\"").count();
    quotes % 2 == 1 || in_block_comment(text, at)
}

/// The dotted name written so far after `import module`, where the
/// cursor is in one.
fn module_import_written(text: &str, at: Position) -> Option<String> {
    let line = text.lines().nth(at.line as usize)?;
    let before: String = line.chars().take(at.column as usize).collect();
    let rest = before.trim_start().strip_prefix("import")?;
    let rest = rest
        .strip_prefix(char::is_whitespace)?
        .trim_start()
        .strip_prefix("module")?;
    let dotted = rest.strip_prefix(char::is_whitespace)?.trim_start();
    dotted
        .chars()
        .all(|character| character.is_alphanumeric() || character == '_' || character == '.')
        .then(|| dotted.to_owned())
}

/// Right after the `/**` of an empty Javadoc comment above a declaration,
/// what jdtls offers there: the comment written out, a tag for each of
/// the declaration's type parameters, parameters, result and exceptions.
fn javadoc_stub(file: &FileView, at: Position) -> Option<Proposal> {
    let line = file.text.lines().nth(at.line as usize)?;
    let before: String = line.chars().take(at.column as usize).collect();
    let after: String = line.chars().skip(at.column as usize).collect();
    if !before.trim_end().ends_with("/**") || !matches!(after.trim(), "" | "*/") {
        return None;
    }
    // Only an empty comment is written out.
    let comment = file
        .tree
        .walk()
        .into_iter()
        .find(|node| node.kind == "block_comment" && node.start < at && at <= node.end)?;
    let inside = comment
        .text
        .trim_start_matches("/**")
        .trim_end_matches("*/");
    if !inside
        .chars()
        .all(|character| character.is_whitespace() || character == '*')
    {
        return None;
    }
    let declaration = file
        .tree
        .walk()
        .into_iter()
        .filter(|node| node.start > at)
        .filter(|node| {
            is_type_declaration(node)
                || matches!(
                    node.kind.as_str(),
                    "method_declaration" | "constructor_declaration" | "field_declaration"
                )
        })
        .min_by_key(|node| node.start)?;
    let mut tags = Vec::new();
    if let Some(parameters) = declaration.child("type_parameters") {
        for parameter in parameters.all("type_parameter") {
            if let Some(name) = parameter
                .children
                .iter()
                .find(|child| child.kind == "type_identifier" || child.kind == "identifier")
            {
                tags.push(format!("@param <{}>", name.text));
            }
        }
    }
    if matches!(
        declaration.kind.as_str(),
        "method_declaration" | "constructor_declaration"
    ) {
        for parameter in crate::feature::semantic::parameters(declaration, &Bindings::new()) {
            tags.push(format!("@param {}", parameter.name));
        }
        if declaration
            .child("type")
            .is_some_and(|returns| returns.kind != "void_type")
        {
            tags.push("@return".to_owned());
        }
        if let Some(throws) = declaration.first("throws") {
            for thrown in throws
                .children
                .iter()
                .filter(|child| child.kind != "throws" && child.kind != ",")
            {
                tags.push(format!("@throws {}", thrown.text));
            }
        }
    }
    // With no tag to write, jdtls offers nothing.
    if tags.is_empty() {
        return None;
    }
    let lines: String = tags.iter().map(|tag| format!(" * {tag}\n")).collect();
    let name = "Javadoc comment".to_owned();
    Some(Proposal {
        name: name.clone(),
        label: name,
        label_detail: None,
        kind: OfferKind::Keyword,
        sort: "0000".to_owned(),
        names: Vec::new(),
        qualified: None,
        shown: Shown {
            kind: Some(ItemKind::Snippet),
            insert: Some(format!("\n * ${{0}}\n{lines}")),
            documentation: Some(lines),
            snippet: true,
            no_import: true,
            ..Shown::default()
        },
    })
}

/// Whether more block comments were opened above the cursor than closed.
fn in_block_comment(text: &str, at: Position) -> bool {
    let above: String = text
        .lines()
        .take(at.line as usize + 1)
        .collect::<Vec<_>>()
        .join("\n");
    let opened = above.matches("/*").count();
    let closed = above.matches("*/").count();
    opened > closed
}

#[cfg(test)]
#[path = "completion_tests.rs"]
mod tests;
