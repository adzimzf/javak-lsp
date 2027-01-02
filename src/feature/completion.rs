//! What `textDocument/completion` offers.
//!
//! A half-typed name is a syntax error, so the file is read with the name
//! completed by a placeholder: the tree is then the tree of the program
//! the user is about to have, and the rest of the server reads it as
//! usual.

use std::sync::Arc;

mod gather;
mod java;
mod jvm_view;
mod members;
mod naming;
mod parentheses;
mod shown;
mod templates;
mod text;
mod visible;

pub use shown::{ItemKind, Shown};

use gather::*;
pub(crate) use members::Request;
use members::*;
pub use text::{tight_type_arguments, typed_prefix};
use text::*;
use visible::*;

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
    /// `super.name` written in a method of that name, the parameter types
    /// the same.
    pub const SUPER_OVERRIDDEN: i32 = 7;
    /// The same, with other parameter types.
    pub const SUPER_SAME_NAME: i32 = 4;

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

    /// A name written without a qualifier, as one in scope is.
    pub const UNQUALIFIED: i32 = 3;
    /// A name the prefix matches by its capitals (`gN` for `getName`).
    pub const CAMEL_CASE: i32 = 5;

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

    /// [`case`], or what the capitals of a camel-case prefix add.
    pub fn spelling(name: &str, prefix: &str) -> i32 {
        let spelled = case(name, prefix);
        if spelled == 0 && crate::feature::query::camel_case_matches(prefix, name) {
            CAMEL_CASE
        } else {
            spelled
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

/// What jdtls writes beside a class made by `new` of an interface or an
/// abstract class.
pub(super) const ANONYMOUS_TYPE: &str = "Anonymous Inner Type";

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
            // jdtls ranks an anonymous class as the type it makes, not as
            // a constructor: a little below the constructors of the same
            // relevance.
            let shown_kind = if proposal.shown.description.as_deref() == Some(ANONYMOUS_TYPE) {
                None
            } else {
                proposal.shown.kind
            };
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
                    .map(|relevance| {
                        jdt_sort_value(relevance + proposed.relevance, shown_kind, offer.kind)
                    }),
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
    let site = Site::at(file, probe_file, at);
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
    /// `probed` is `file` with the name being typed completed by the
    /// placeholder (see [`gather`]). The call statement is read from it, so
    /// that a cursor with no name typed after the `.` is read as one typed.
    fn at(file: &FileView, probed: &FileView, at: Position) -> Self {
        let line = file.text.lines().nth(at.line as usize).unwrap_or_default();
        let units: Vec<u16> = line.encode_utf16().collect();
        let split = (at.column as usize).min(units.len());
        let after = String::from_utf16_lossy(&units[split..]);
        // `settings().n|(key)`: the call's parentheses are written already.
        let rest_of_name = after
            .trim_start_matches(|character: char| character.is_alphanumeric() || character == '_');
        // Something typed between the `.` and the cursor.
        let named = !String::from_utf16_lossy(&units[..split]).ends_with('.');
        let call_ends = if features(file.language).offers_jdt_completion_extras() {
            rewritten_call_statement(probed, at, named)
                .map(|end| written_position(file, probed, at, end))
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

/// Maps `end`, a position in the probed file, back to the written file. The
/// probe changes only the cursor's line, and only the text from the cursor
/// on moves, so a position on that line moves by the change in its length.
fn written_position(file: &FileView, probed: &FileView, at: Position, end: Position) -> Position {
    if end.line != at.line {
        return end;
    }
    let length = |text: &str| {
        text.lines()
            .nth(at.line as usize)
            .unwrap_or_default()
            .encode_utf16()
            .count() as i64
    };
    let added = length(&probed.text) - length(&file.text);
    Position {
        line: end.line,
        column: (i64::from(end.column) - added).max(0) as u32,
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
fn rewritten_call_statement(file: &FileView, at: Position, named: bool) -> Option<Position> {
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
    // With no name typed (`field.items().|(x);`, `items().|(x);`), a call
    // with no arguments on a plain name or on nothing is read as a plain
    // name is: in a method body the call is not rewritten, in a body JDT
    // recovers its parse of it is. `this.items()` and `a().b()` are read as
    // expressions, and so is any call once a name is typed.
    let plain_call = !named
        && receiver.kind == "method_invocation"
        && receiver.child("arguments").is_some_and(|arguments| {
            !arguments
                .children
                .iter()
                .any(|child| !matches!(child.kind.as_str(), "(" | ")") && !child.kind.ends_with("comment"))
        })
        && receiver.child("object").is_none_or(plain_name);
    (!(plain_name(receiver) || plain_call) || in_recovered_body(&path[..index]))
        .then_some(statement.end)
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

#[cfg(test)]
#[path = "completion_tests.rs"]
mod tests;

/// Where a member is being completed: after the `.` of a value.
pub struct MemberSite {
    /// The file read with the name being typed completed by a placeholder.
    pub world: Snapshot,
    /// The type of the value before the dot.
    pub receiver: Type,
    /// What is typed of the name already.
    pub prefix: String,
    /// The receiver names a type (`Checks.`), not a value: `receiver` is
    /// that type, and its static members are what is completed.
    pub names_type: bool,
    /// The type the place the value stands in wants, where it says
    /// (`Boolean` of `fun run(): Boolean = names.i`).
    pub expected: Option<Type>,
}

/// The value whose members are being completed at `at`, if a value's are.
pub fn member_site(snapshot: &Snapshot, file: &FileView, at: Position) -> Option<MemberSite> {
    let prefix = typed_prefix(&file.text, at);
    if in_comment_or_string(file.language, &file.text, at) {
        return None;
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
    let (receiver, names_type, expected) = {
        let probe_file = world.file(&file.uri)?;
        let name = probe_node(&probe_file.tree)?;
        let path = path_to(&probe_file.tree, name.start);
        let receiver = receiver_of(&path, name)?;
        // What the whole `value.name` is wanted as; none inside a longer
        // chain (`value.name.more`), which is wanted as something else,
        // unless the language ranks by the type of the whole chain.
        let whole_chain = features(probe_file.language).wants_whole_chain_type();
        let in_chain = |at: usize| {
            at.checked_sub(1).and_then(|parent| path.get(parent)).is_some_and(|parent| {
                matches!(parent.kind.as_str(), "field_access" | "method_invocation")
            })
        };
        let expected = path
            .iter()
            .rposition(|node| std::ptr::eq(*node, name))
            .and_then(|at| at.checked_sub(1))
            .map(|mut at| {
                while whole_chain && in_chain(at) {
                    at -= 1;
                }
                at
            })
            .filter(|at| whole_chain || !in_chain(*at))
            .and_then(|at| world.expected_type_of(path[at], probe_file));
        if names_a_type(&world, probe_file, receiver)
            || names_a_nested_type(&world, probe_file, receiver)
        {
            let named = Type {
                name: receiver.text.trim().to_owned(),
                ..Type::default()
            };
            (named, true, expected)
        } else {
            // What the language knows of the value here, a smart cast
            // included, before what it was declared as.
            let typed = world
                .type_of_expression(receiver, probe_file)
                .or_else(|| type_of_receiver(&world, probe_file, receiver))?;
            // After a safe call (`value?.name`) the value is not null, so
            // its members are those of the type without its `?`.
            let typed = if after_safe_call(&probe_file.text, name.start) {
                Type { nullable: false, ..typed }
            } else if ends_in_safe_call(receiver) {
                // `value?.name.` is a nullable value: the chain ends in null
                // when `value` does.
                Type { nullable: true, ..typed }
            } else {
                typed
            };
            (typed, false, expected)
        }
    };
    Some(MemberSite {
        world,
        receiver,
        prefix,
        names_type,
        expected,
    })
}

/// Whether the access `node` is written with a `?.` before its name.
fn ends_in_safe_call(node: &Syn) -> bool {
    node.children.iter().any(|child| child.text == "?.")
}

/// Whether the name at `at` follows a `?.`, where the language has one.
fn after_safe_call(text: &str, at: Position) -> bool {
    let Some(line) = text.lines().nth(at.line as usize) else {
        return false;
    };
    line.get(..at.column as usize)
        .is_some_and(|before| before.trim_end().ends_with("?."))
}

/// What a name written after `import ` can go on with: the types of the
/// package `qualifier` (`""` for none) and the packages one segment below
/// it, whose names start with `prefix`, each as a full dotted name, sorted.
pub fn import_names(snapshot: &Snapshot, qualifier: &str, prefix: &str) -> (Vec<String>, Vec<String>) {
    let types = if qualifier.is_empty() {
        Vec::new()
    } else {
        types_in_package(snapshot, qualifier, prefix)
            .into_iter()
            .map(|offer| offer.name)
            .collect()
    };
    let start = if qualifier.is_empty() {
        prefix.to_owned()
    } else {
        format!("{qualifier}.{prefix}")
    };
    let below = if qualifier.is_empty() {
        0
    } else {
        qualifier.len() + 1
    };
    let packages = packages(snapshot, &start)
        .into_iter()
        .map(|offer| offer.name)
        .filter(|name| !name[below..].contains('.'))
        .collect();
    (types, packages)
}
