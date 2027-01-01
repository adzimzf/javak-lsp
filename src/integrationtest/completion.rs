//! How a completion answer is recorded and how two of them are compared.
//!
//! A case's `//= expected` block is what jdtls answers, as jdtls sent it: its
//! JSON, with every item as `completionItem/resolve` returns it ([`resolved`]),
//! since jdtls fills in an item's documentation and its imports only then.
//! Nobody writes it by hand, so the expectation is jdtls's and no one's
//! reading of it.
//!
//! Two answers agree when an editor would show and do the same with them
//! ([`shown`]): the same items, in the same order, each with the same label,
//! kind, deprecation, detail, first line of documentation, text written over
//! the same source text, imports added and command run. How a server packs
//! that on the wire is its own business, so these are not compared:
//!
//! - `data`, and the request and proposal ids jdtls keeps in it: what a server
//!   needs to resolve its own item.
//! - The `java.completion.onDidSelect` command: jdtls's bookkeeping of which
//!   item was chosen. Any other command is compared.
//! - `sortText` itself: only the order it puts the items in.
//! - `itemDefaults` against the same value on every item, `textEditText`
//!   against a `textEdit`, an `insertText` beside an edit (an editor uses the
//!   edit), `${0}` against `$0`, a `$0` at the very end against none.
//! - `filterText`, `commitCharacters`, the `replace` range of an
//!   insert-or-replace edit (an editor inserts unless told otherwise) and
//!   `isIncomplete`, but for the cut below.
//!
//! One jdtls bug is acknowledged, and only that one ([`acknowledge_inline_return_bug`]):
//! the garbled Javadoc jdtls writes for a `{@return ...}` that starts with an
//! inline tag. javak-lsp is not asked to reproduce it; it is asked to say the
//! same words.
//!
//! jdtls is recorded on a whole JDK; a case's server reads the harness's cut
//! of one (`jdk/files.txt`). A type or package that is in neither the cut nor
//! the fixture is one no case can be asked about, so it is left out of both
//! answers ([`World`]). And where jdtls cut its answer short
//! (`isIncomplete`, `java.completion.maxResults`), an item it did not list is
//! no difference if it ranks below everything both answers list, or if it is a
//! type that ranks no better than the worst type jdtls lists ([`Shown::drop_unlisted_tail`]).
//!
//! A case marked `//= expected (unordered)` ([`super::cases`]) asks for the
//! same items in any order ([`unordered_difference`]).

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde_json::{Value, json};

use super::fixture::Fixture;
use super::server::{OnError, Session};

/// Commands a server runs for itself once an item is chosen, which change
/// nothing the user sees.
const BOOKKEEPING_COMMANDS: &[&str] = &["java.completion.onDidSelect"];

/// `CompletionItemKind` of a class, an interface, an enum, a struct and a
/// constructor (what `new Str` offers for a type).
const TYPE_KINDS: [u64; 5] = [7, 8, 13, 22, CONSTRUCTOR_KIND];

/// `CompletionItemKind.Constructor`: what `new Str` offers instead of a type.
const CONSTRUCTOR_KIND: u64 = 4;

/// `CompletionItemKind.Module`, which is how jdtls lists a package.
const PACKAGE_KIND: u64 = 9;

const NOTHING: &str = "(nothing)";

/// The completion answer with every item replaced by what
/// `completionItem/resolve` answers for it, as an editor resolves the item
/// it shows. An item without `data` is sent with the list's default `data`,
/// as the protocol says a client does. An item the server does not resolve
/// stays as it was listed.
pub(super) async fn resolved(session: &mut Session, answer: Value) -> Value {
    let Some(items) = items_of(&answer).map(<[Value]>::to_vec) else {
        return answer;
    };
    let default_data = answer["itemDefaults"]["data"].clone();
    let mut filled = Vec::with_capacity(items.len());
    for mut item in items {
        if item.get("data").is_none() && !default_data.is_null() {
            item["data"] = default_data.clone();
        }
        let resolved = session
            .request_until(
                "completionItem/resolve",
                item.clone(),
                OnError::AnswerNothing,
                |_| true,
            )
            .await;
        filled.push(if resolved.is_object() { resolved } else { item });
    }
    match answer {
        Value::Array(_) => Value::Array(filled),
        mut list => {
            list["items"] = Value::Array(filled);
            list
        }
    }
}

/// `None` when `expected` and `actual` (two recorded answers) show the same,
/// otherwise both as an editor shows them, with the lines that differ marked.
pub(super) fn difference(
    expected: &str,
    actual: &str,
    fixture: &Fixture,
    whole_jdk: bool,
) -> Option<String> {
    let world = World::of(fixture, whole_jdk);
    let expected = parse(expected);
    let mut actual = parse(actual);
    acknowledge_inline_return_bug(&expected, &mut actual);
    let expected = Shown::of(&expected, fixture, &world, true);
    let mut actual = Shown::of(&actual, fixture, &world, true);
    if expected.cut_short {
        actual.drop_unlisted_tail(&expected);
        let mut expected = expected;
        expected.drop_unlisted_in_cut(&mut actual);
        return compare(expected, actual);
    }
    compare(expected, actual)
}

/// [`difference`] for a case marked `(unordered)`: the items are compared
/// as a multiset, so only their order is free. A missing, extra, repeated or
/// changed item is a difference. The allowances for an answer cut short are
/// by position, so none of them applies.
pub(super) fn unordered_difference(
    expected: &str,
    actual: &str,
    fixture: &Fixture,
    whole_jdk: bool,
) -> Option<String> {
    let world = World::of(fixture, whole_jdk);
    let expected = parse(expected);
    let mut actual = parse(actual);
    acknowledge_inline_return_bug(&expected, &mut actual);
    let mut expected = Shown::of(&expected, fixture, &world, false);
    let mut actual = Shown::of(&actual, fixture, &world, false);
    // `ranks` stays as it was: nothing reads it after this.
    expected.items.sort_by(|a, b| a.1.cmp(&b.1));
    actual.items.sort_by(|a, b| a.1.cmp(&b.1));
    compare(expected, actual)
}

fn compare(expected: Shown, actual: Shown) -> Option<String> {
    let (expected, actual) = (expected.text(), actual.text());
    (expected != actual).then(|| line_diff(&expected, &actual))
}

/// A known jdtls bug, acknowledged by the Maintainer: javak-lsp is not
/// compatible with it.
///
/// jdtls renders `{@return ...}` Javadoc whose text starts with an inline tag
/// into garbled markdown: the braces of the tags are kept, the backticks and
/// brackets land in the wrong place, the spaces after a tag are lost, and
/// the "Returns" section is left empty. `String.isBlank()` (JDK 25, `{@return
/// {@code true} if the string is {@linkplain #isEmpty empty} or contains only
/// {@linkplain Character#isWhitespace(int) white space} codepoints, otherwise
/// {@code false}}`), recorded from jdtls 1.63.0 twice, is answered as
///
/// ```text
/// Returns .`true}if the string is `[empty}or contains
/// only](<library>/java.base/java/lang/String.java)[white space}codepoints,
/// otherwise](<library>/java.base/java/lang/Character.java)`false`
///
/// * **Returns:**
///   *
/// * **Since:**
/// ```
///
/// where the correct markdown is "Returns `true` if the string is
/// [empty](...) or contains only [white space](...) codepoints, otherwise
/// `false`."
///
/// What is acknowledged is that one difference and nothing wider. A documentation
/// is garbled this way when its first paragraph has a `}` that closes nothing
/// and its "Returns" section is an empty bullet. For such an item of jdtls's
/// answer, an item of the other answer with the same label and detail whose
/// first paragraph says the same words (leaving out every mark, link target
/// and space) is taken to have jdtls's documentation. A different word, any
/// other line of the item, and a documentation jdtls did not garble are still
/// compared as they are.
fn acknowledge_inline_return_bug(expected: &Value, actual: &mut Value) {
    let Some(garbled) = items_of(expected) else {
        return;
    };
    let items = if actual.is_array() {
        actual.as_array_mut()
    } else {
        actual.get_mut("items").and_then(Value::as_array_mut)
    };
    let Some(items) = items else {
        return;
    };
    for jdtls in garbled {
        let documentation = documentation_text(jdtls);
        if !is_garbled_inline_return(documentation) {
            continue;
        }
        let words = paragraph_words(documentation);
        for item in items.iter_mut().filter(|item| {
            item["label"] == jdtls["label"]
                && item["detail"] == jdtls["detail"]
                && paragraph_words(documentation_text(item)) == words
        }) {
            item["documentation"] = jdtls["documentation"].clone();
        }
    }
}

fn documentation_text(item: &Value) -> &str {
    match &item["documentation"] {
        Value::String(text) => text,
        other => other["value"].as_str().unwrap_or_default(),
    }
}

fn first_paragraph(documentation: &str) -> &str {
    documentation.split("\n\n").next().unwrap_or_default()
}

/// A `}` with no `{` open before it, in the first paragraph, and an empty
/// "Returns" bullet that is empty or cut at the end of the tag's first line:
/// the signature of [`acknowledge_inline_return_bug`].
fn is_garbled_inline_return(documentation: &str) -> bool {
    let mut open = 0usize;
    let unbalanced = first_paragraph(documentation)
        .chars()
        .any(|character| match character {
            '{' => {
                open += 1;
                false
            }
            '}' if open == 0 => true,
            '}' => {
                open -= 1;
                false
            }
            _ => false,
        });
    unbalanced && returns_bullet_is_cut_or_empty(documentation)
}

/// The "Returns" bullet is empty, or it holds only the first line of a
/// `{@return ...}` tag that spans two lines (`Class.accessFlags()`): the
/// bullet is then the start of the first paragraph, after "Returns ".
fn returns_bullet_is_cut_or_empty(documentation: &str) -> bool {
    let Some((_, after)) = documentation.split_once("* **Returns:**\n  * ") else {
        return false;
    };
    let bullet = after.lines().next().unwrap_or_default().trim_end();
    bullet.is_empty()
        || first_paragraph(documentation)
            .strip_prefix("Returns ")
            .is_some_and(|text| text.starts_with(bullet))
}

/// The words of the first paragraph: link targets dropped, every other
/// character that is not a letter or a digit a separator.
fn paragraph_words(documentation: &str) -> Vec<String> {
    let mut text = String::new();
    let mut rest = first_paragraph(documentation);
    while let Some(at) = rest.find("](") {
        let Some(close) = rest[at..].find(')') else {
            break;
        };
        text.push_str(&rest[..at]);
        text.push(' ');
        rest = &rest[at + close + 1..];
    }
    text.push_str(rest);
    text.split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_owned)
        .collect()
}

fn parse(answer: &str) -> Value {
    serde_json::from_str(answer.trim()).unwrap_or_else(|_| Value::String(answer.trim().to_owned()))
}

fn items_of(answer: &Value) -> Option<&[Value]> {
    match answer {
        Value::Array(items) => Some(items),
        Value::Object(list) => list.get("items")?.as_array().map(Vec::as_slice),
        _ => None,
    }
}

struct Shown {
    /// Each item's identity (its key, see [`identity`]) and its whole text,
    /// best first.
    items: Vec<(String, String)>,
    /// Each item of `items`: its `sortText` (its label without one), whether
    /// it is a type and whether it is a package.
    ranks: Vec<(String, bool, bool)>,
    /// The last (lowest) `sortText` of any type the answer lists, the ones the
    /// harness's cut of the JDK leaves out included.
    worst_type: Option<String>,
    /// The server said there was more than it listed.
    cut_short: bool,
}

impl Shown {
    /// `once` shows an item the answer repeats one time only.
    fn of(answer: &Value, fixture: &Fixture, world: &World, once: bool) -> Self {
        if let Value::String(unparsed) = answer {
            return Self {
                items: vec![(unparsed.clone(), unparsed.clone())],
                ranks: vec![(String::new(), false, false)],
                worst_type: None,
                cut_short: false,
            };
        }
        let defaults = &answer["itemDefaults"];
        let is_type = |item: &Value| {
            item["kind"]
                .as_u64()
                .is_some_and(|kind| TYPE_KINDS.contains(&kind))
        };
        let sort_key_of = |item: &Value| {
            item["sortText"]
                .as_str()
                .or_else(|| item["label"].as_str())
                .unwrap_or_default()
                .to_owned()
        };
        let worst_type = items_of(answer)
            .unwrap_or_default()
            .iter()
            .filter(|item| is_type(item))
            .map(sort_key_of)
            .max();
        let is_package = |item: &Value| item["kind"].as_u64() == Some(PACKAGE_KIND);
        let mut ranked: Vec<(String, String, String, String, bool, bool)> = items_of(answer)
            .unwrap_or_default()
            .iter()
            .filter(|item| world.holds(item))
            .filter_map(|item| {
                let label = item["label"].as_str()?;
                let text = shown_item(item, defaults, fixture);
                let key = identity(&text);
                Some((
                    sort_key_of(item),
                    label.to_owned(),
                    key,
                    text,
                    is_type(item),
                    is_package(item),
                ))
            })
            .collect();
        ranked.sort();
        if once {
            ranked.dedup_by(|a, b| a.2 == b.2 && a.3 == b.3);
        }
        let mut items = Vec::with_capacity(ranked.len());
        let mut ranks = Vec::with_capacity(ranked.len());
        for (sort_key, _, key, text, is_type, is_package) in ranked {
            items.push((key, text));
            ranks.push((sort_key, is_type, is_package));
        }
        Self {
            items,
            ranks,
            worst_type,
            cut_short: answer["isIncomplete"].as_bool() == Some(true),
        }
    }

    /// Leaves out what `reference` would have listed had it not been cut
    /// short:
    ///
    /// - the items after the last one both list, and
    /// - the types it does not list that rank no better than the types it
    ///   does. jdtls keeps the first `maxResults` proposals it finds, types
    ///   last and in an order only its index knows, so inside the last
    ///   relevance bucket it reaches nobody else can tell which it kept; and a
    ///   server reading the smaller JDK has fewer matches, so it reaches
    ///   further down. Where "no better" starts is read from this answer's own
    ///   order (`sortText` is each server's own): the worst type both list;
    ///   with none, the last item both list that jdtls ranks above its worst
    ///   type; and when jdtls lists no type at all, its cut came before the
    ///   types and nothing ranks better.
    ///
    /// - the packages it does not list when it lists no type: packages are found
    ///   before types, so its cut came inside them.
    ///
    /// A type that ranks better, and anything else it does not list, stays a
    /// difference.
    fn drop_unlisted_tail(&mut self, reference: &Self) {
        let listed: HashSet<&str> = reference
            .items
            .iter()
            .map(|(key, _)| key.as_str())
            .collect();
        let jdtls_rank: HashMap<&str, &str> = reference
            .items
            .iter()
            .zip(&reference.ranks)
            .map(|((key, _), (sort_key, _, _))| (key.as_str(), sort_key.as_str()))
            .collect();
        let shared = |index: usize| listed.contains(self.items[index].0.as_str());
        let worst_shared_type = (0..self.items.len())
            .filter(|&index| self.ranks[index].1 && shared(index))
            .max_by(|&a, &b| self.ranks[a].0.cmp(&self.ranks[b].0));
        // The sort text from which a type ranks no better, in this answer's
        // order: by sort text, or, past the item at `after`, by position.
        enum NoBetter {
            SortText(String),
            After(usize),
            Everywhere,
            Nowhere,
        }
        let no_better = match (worst_shared_type, &reference.worst_type) {
            (Some(index), _) => NoBetter::SortText(self.ranks[index].0.clone()),
            (None, None) => NoBetter::Everywhere,
            (None, Some(worst)) => (0..self.items.len())
                .rfind(|&index| {
                    shared(index)
                        && jdtls_rank
                            .get(self.items[index].0.as_str())
                            .is_some_and(|sort_key| sort_key < &worst.as_str())
                })
                .map_or(NoBetter::Nowhere, NoBetter::After),
        };
        let last_shared = (0..self.items.len()).rfind(|&index| shared(index));
        let ranks = self.ranks.clone();
        self.retain_by_index(|at, key, _| {
            let (sort_key, is_type, is_package) = &ranks[at];
            if listed.contains(key) {
                return true;
            }
            let after_shared = last_shared.is_some_and(|last| at > last);
            let beyond = *is_type
                && match &no_better {
                    NoBetter::SortText(worst) => sort_key >= worst,
                    NoBetter::After(anchor) => at > *anchor,
                    NoBetter::Everywhere => true,
                    NoBetter::Nowhere => false,
                };
            // Packages are found before types: a cut that reached no type
            // came inside the packages, in an order only jdtls's index knows.
            let cut_among_packages = *is_package && reference.worst_type.is_none();
            !(after_shared || beyond || cut_among_packages)
        });
    }

    /// Keeps the items `keep(position, key, text)` says, and their ranks.
    fn retain_by_index(&mut self, mut keep: impl FnMut(usize, &str, &str) -> bool) {
        let kept: Vec<bool> = self
            .items
            .iter()
            .enumerate()
            .map(|(at, (key, text))| keep(at, key, text))
            .collect();
        let mut flags = kept.iter();
        self.items.retain(|_| *flags.next().expect("a flag per item"));
        let mut flags = kept.iter();
        self.ranks.retain(|_| *flags.next().expect("a flag per rank"));
    }

    /// `self` is cut short. What it lists inside the last relevance bucket it
    /// reaches is what its index happened to find first, and nothing says
    /// `other` would find the same: the types in that bucket or below that
    /// only `other` lists are no difference, and, when `other` is cut short
    /// too, neither are the ones only `self` lists. `self`
    /// is jdtls's answer, whose `sortText` names the buckets; `other`'s own
    /// `sortText` is not comparable, so its order puts the types it lists
    /// that are not in the bucket first, and what follows them is what its
    /// cut reached. A type ranked better than that bucket stays a
    /// difference.
    fn drop_unlisted_in_cut(&mut self, other: &mut Self) {
        let in_other: HashSet<String> = other.items.iter().map(|(_, text)| text.clone()).collect();
        let in_self: HashSet<String> = self.items.iter().map(|(_, text)| text.clone()).collect();
        let sort_of: HashMap<String, String> = self
            .items
            .iter()
            .zip(&self.ranks)
            .map(|((_, text), (sort_key, _, _))| (text.clone(), sort_key.clone()))
            .collect();
        let Some(bucket) = other
            .items
            .iter()
            .zip(&other.ranks)
            .filter(|((_, text), (_, is_type, _))| *is_type && in_self.contains(text))
            .filter_map(|((_, text), _)| sort_of.get(text))
            .max()
            .cloned()
        else {
            return;
        };
        // In `other`'s order, the last item both list that jdtls ranks better
        // than the bucket.
        let anchor = other
            .items
            .iter()
            .enumerate()
            .rfind(|(_, (_, text))| sort_of.get(text).is_some_and(|sort_key| *sort_key < bucket))
            .map(|(at, _)| at);
        let other_ranks = other.ranks.clone();
        // When `other` words its `sortText` as jdtls does, its own sort text
        // already says what ranks no better ([`Self::drop_unlisted_tail`]).
        let same_scheme = other
            .items
            .iter()
            .zip(&other_ranks)
            .any(|((_, text), (sort_key, _, _))| sort_of.get(text) == Some(sort_key));
        if !same_scheme {
            other.retain_by_index(|at, _, text| {
                in_self.contains(text)
                    || !other_ranks[at].1
                    || anchor.is_some_and(|anchor| at <= anchor)
            });
        }
        if !other.cut_short {
            return;
        }
        let self_ranks = self.ranks.clone();
        self.retain_by_index(|at, _, text| {
            in_other.contains(text) || !self_ranks[at].1 || self_ranks[at].0 < bucket
        });
    }

    fn text(&self) -> String {
        if self.items.is_empty() {
            return format!("{NOTHING}\n");
        }
        let mut text = String::new();
        for (_, item) in &self.items {
            text.push_str(item);
            text.push('\n');
        }
        text
    }
}

/// One item as an editor shows it and what choosing it does:
///
/// ```text
/// test(String x) · void  method  deprecated
///   inserts test(${1:x}); over "tes"
///   detail Test.test(String x) : void
///   doc The first line of its Javadoc.
///   adds import java.util.List;
///   runs editor.action.triggerParameterHints
/// ```
/// What tells one item from another that reads alike: its first line and its
/// `detail` line, which holds the qualified name (`String()` of `java.lang` and
/// of `com.sun.org.apache.xpath.internal.operations` share the first line).
fn identity(text: &str) -> String {
    text.lines()
        .enumerate()
        .filter(|(at, line)| *at == 0 || line.starts_with("  detail "))
        .map(|(_, line)| line)
        .collect::<Vec<_>>()
        .join("\n")
}

fn shown_item(item: &Value, defaults: &Value, fixture: &Fixture) -> String {
    let (label, description) = presented_label(item);
    let deprecated = item["deprecated"].as_bool() == Some(true)
        || item["tags"]
            .as_array()
            .is_some_and(|tags| tags.iter().any(|tag| tag.as_u64() == Some(1)));
    let mut lines = vec![format!(
        "{label}{}  {}{}{}",
        if description.is_empty() {
            String::new()
        } else {
            format!(" · {description}")
        },
        completion_kind(item["kind"].as_u64()),
        if deprecated { "  deprecated" } else { "" },
        if item["preselect"].as_bool() == Some(true) {
            "  preselected"
        } else {
            ""
        },
    )];

    let (text, range) = inserted(item, defaults);
    let snippet = item
        .get("insertTextFormat")
        .or_else(|| defaults.get("insertTextFormat"))
        .and_then(Value::as_u64)
        == Some(2);
    let text = if snippet {
        snippet_text(&text)
    } else {
        text.replace('$', "\\$")
    };
    let as_is = item
        .get("insertTextMode")
        .or_else(|| defaults.get("insertTextMode"))
        .and_then(Value::as_u64)
        == Some(1);
    let replaced = range.map_or_else(
        || word_before_cursor(fixture),
        |range| cursor_file_text(fixture, range),
    );
    lines.push(format!(
        "  inserts {}{} over {replaced:?}",
        one_line(&text),
        if as_is && text.contains('\n') {
            " (indented as is)"
        } else {
            ""
        }
    ));

    if let Some(detail) = item["detail"]
        .as_str()
        .map(str::trim)
        .filter(|detail| !detail.is_empty())
    {
        lines.push(format!("  detail {}", one_line(detail)));
    }
    let documentation = match &item["documentation"] {
        Value::String(text) => text.as_str(),
        other => other["value"].as_str().unwrap_or_default(),
    };
    if let Some(first) = documentation
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with("```"))
    {
        lines.push(format!("  doc {}", without_link_targets(first)));
    }
    let mut added: Vec<String> = item["additionalTextEdits"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|edit| edit["newText"].as_str())
        .map(|text| one_line(text.trim()))
        .filter(|text| !text.is_empty())
        .map(|text| format!("  adds {text}"))
        .collect();
    added.sort();
    lines.extend(added);
    if let Some(command) = item["command"]["command"].as_str()
        && !BOOKKEEPING_COMMANDS.contains(&command)
    {
        lines.push(format!("  runs {command}"));
    }
    lines.join("\n")
}

/// The label an editor shows and the description beside it: the label and
/// its `labelDetails`, or, for a server that writes them into the label
/// itself, the label cut where they start — `test(String x) : void` (a
/// member and its type) or `List - java.util` (a type and its package).
fn presented_label(item: &Value) -> (String, String) {
    let label = item["label"].as_str().unwrap_or_default();
    let details = &item["labelDetails"];
    if details.is_object() {
        let detail = details["detail"].as_str().unwrap_or_default();
        let description = details["description"].as_str().unwrap_or_default();
        return (format!("{label}{detail}"), description.to_owned());
    }
    for separator in [" : ", " - "] {
        if let Some((shown, description)) = label.rsplit_once(separator) {
            return (shown.to_owned(), description.to_owned());
        }
    }
    (label.to_owned(), String::new())
}

/// What choosing `item` writes, and the range it writes over when the
/// answer names one: its own `textEdit`, or the list's `editRange` with the
/// item's `textEditText` (or `insertText`, or label) as the text.
fn inserted<'a>(item: &'a Value, defaults: &'a Value) -> (String, Option<&'a Value>) {
    let label = item["label"].as_str().unwrap_or_default();
    let edit = &item["textEdit"];
    if let Some(text) = edit["newText"].as_str() {
        let range = edit.get("range").or_else(|| edit.get("insert"));
        return (text.to_owned(), range);
    }
    let default_range = &defaults["editRange"];
    let default_range = if default_range.get("insert").is_some() {
        Some(&default_range["insert"])
    } else if default_range.get("start").is_some() {
        Some(default_range)
    } else {
        None
    };
    let text = default_range
        .and_then(|_| item["textEditText"].as_str())
        .or_else(|| item["insertText"].as_str())
        .unwrap_or(label);
    (text.to_owned(), default_range)
}

/// A snippet written one way for what an editor does with it: `${0}` is
/// `$0`, and a final tab stop at the very end is where the cursor ends
/// without one.
fn snippet_text(snippet: &str) -> String {
    let mut text = String::with_capacity(snippet.len());
    let mut rest = snippet;
    while let Some(at) = rest.find("${") {
        text.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let digits = after.chars().take_while(char::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with('}') {
            text.push('$');
            text.push_str(&after[..digits]);
            rest = &after[digits + 1..];
        } else {
            text.push_str("${");
            rest = after;
        }
    }
    text.push_str(rest);
    match text.strip_suffix("$0") {
        Some(stripped) if !stripped.ends_with('\\') => stripped.to_owned(),
        _ => text,
    }
}

/// `text` on one line: a snippet's newlines and tabs written `\n`, `\t`.
fn one_line(text: &str) -> String {
    text.replace('\n', "\\n").replace('\t', "\\t")
}

/// A Markdown line with its links' targets left out: they point into the
/// temporary workspace or a server's own scheme (`jdt://`).
fn without_link_targets(line: &str) -> String {
    let mut shown = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("](") {
        let Some(close) = rest[at..].find(')') else {
            break;
        };
        shown.push_str(&rest[..=at]);
        rest = &rest[at + close + 1..];
    }
    shown.push_str(rest);
    shown
}

/// The identifier in front of the cursor: what an editor replaces with an
/// item that names no range of its own.
fn word_before_cursor(fixture: &Fixture) -> String {
    let cursor = &fixture.cursor;
    let line = fixture
        .line(&format!("/{}", cursor.path), cursor.line as usize)
        .unwrap_or_default();
    let units: Vec<u16> = line.encode_utf16().collect();
    let before = String::from_utf16_lossy(&units[..(cursor.character as usize).min(units.len())]);
    let word: String = before
        .chars()
        .rev()
        .take_while(|character| character.is_alphanumeric() || matches!(character, '_' | '$'))
        .collect();
    word.chars().rev().collect()
}

/// The text of the cursor's file a range covers.
fn cursor_file_text(fixture: &Fixture, range: &Value) -> String {
    let text = fixture.text(&fixture.cursor.path).unwrap_or_default();
    let (start, end) = (
        byte_offset(text, &range["start"]),
        byte_offset(text, &range["end"]),
    );
    text.get(start..end.max(start))
        .unwrap_or_default()
        .to_owned()
}

/// The byte offset in `text` of an LSP position, which counts UTF-16 units.
fn byte_offset(text: &str, position: &Value) -> usize {
    let line = position["line"].as_u64().unwrap_or(0) as usize;
    let Some(start) = std::iter::once(0)
        .chain(text.match_indices('\n').map(|(at, _)| at + 1))
        .nth(line)
    else {
        return text.len();
    };
    let mut units = position["character"].as_u64().unwrap_or(0) as usize;
    let mut end = start;
    for character in text[start..].chars() {
        if units == 0 || character == '\n' {
            break;
        }
        units = units.saturating_sub(character.len_utf16());
        end += character.len_utf8();
    }
    end
}

fn completion_kind(kind: Option<u64>) -> &'static str {
    match kind {
        Some(1) => "text",
        Some(2) => "method",
        Some(3) => "function",
        Some(4) => "constructor",
        Some(5) => "field",
        Some(6) => "variable",
        Some(7) => "class",
        Some(8) => "interface",
        Some(9) => "module",
        Some(10) => "property",
        Some(11) => "unit",
        Some(12) => "value",
        Some(13) => "enum",
        Some(14) => "keyword",
        Some(15) => "snippet",
        Some(16) => "color",
        Some(17) => "file",
        Some(18) => "reference",
        Some(19) => "folder",
        Some(20) => "enum-member",
        Some(21) => "constant",
        Some(22) => "struct",
        Some(23) => "event",
        Some(24) => "operator",
        Some(25) => "type-parameter",
        _ => "(no kind)",
    }
}

/// The types and packages a case's server can know of: the fixture's and
/// the harness JDK's (`jdk/files.txt`). jdtls, reading a whole JDK, offers
/// thousands more.
struct World<'a> {
    fixture: &'a Fixture,
    /// Both servers read a whole JDK and the project's libraries (a
    /// benchmark): nothing is out of reach.
    everything: bool,
    /// Each harness JDK file as a path below its module, without `.java`:
    /// `java/lang/String`.
    jdk_types: &'static HashSet<String>,
}

impl<'a> World<'a> {
    fn of(fixture: &'a Fixture, everything: bool) -> Self {
        Self {
            fixture,
            everything,
            jdk_types: harness_jdk_types(),
        }
    }

    /// Whether `item` names something in this world. Only a type, named by
    /// its qualified name in `detail`, or a package (`module`) can be from
    /// outside it; a member is only reached through its type.
    fn holds(&self, item: &Value) -> bool {
        if self.everything {
            return true;
        }
        let qualified = match item["kind"].as_u64() {
            Some(7 | 8 | 13 | 22) => item["detail"].as_str().unwrap_or_default(),
            // A constructor, `java.lang.StringBuffer.StringBuffer(String str)`
            // is offered for `new Str`, so it is as far away as its type.
            Some(CONSTRUCTOR_KIND) => constructed_type(item["detail"].as_str().unwrap_or_default()),
            Some(9) => return self.has_package(item["label"].as_str().unwrap_or_default()),
            _ => return true,
        };
        let is_qualified_name = qualified.contains('.')
            && qualified.chars().all(|character| {
                character.is_alphanumeric() || matches!(character, '.' | '_' | '$')
            });
        if !is_qualified_name {
            return true;
        }
        let segments: Vec<&str> = qualified.split('.').collect();
        let simple = segments.last().copied().unwrap_or_default();
        if self.fixture_spells(simple) {
            return true;
        }
        // `java.util.Map.Entry` is declared in `java/util/Map`.
        (1..=segments.len()).rev().any(|end| {
            let path = segments[..end].join("/");
            self.jdk_types.contains(&path)
                || self
                    .fixture
                    .files
                    .iter()
                    .any(|file| file.path.trim_end_matches(".java") == path)
        })
    }

    fn has_package(&self, package: &str) -> bool {
        let directory = format!("{}/", package.replace('.', "/"));
        self.jdk_types
            .iter()
            .any(|path| path.starts_with(&directory))
            || self.fixture.files.iter().any(|file| {
                file.path.starts_with(&directory)
                    || file.text.contains(&format!("package {package}"))
            })
    }

    fn fixture_spells(&self, name: &str) -> bool {
        self.fixture.files.iter().any(|file| {
            file.text
                .match_indices(name)
                .any(|(at, _)| is_whole_word(&file.text, at, name.len()))
        })
    }
}

/// The qualified name of the type a constructor's `detail` builds:
/// `java.lang.StringBuffer.StringBuffer(String str)` is of `java.lang.StringBuffer`.
/// Anything else is left as it is.
fn constructed_type(detail: &str) -> &str {
    let Some((name, _)) = detail.split_once('(') else {
        return detail;
    };
    match name.rsplit_once('.') {
        Some((owner, simple)) if owner.ends_with(&format!(".{simple}")) => owner,
        _ => name,
    }
}

fn is_whole_word(text: &str, at: usize, length: usize) -> bool {
    let is_part = |character: char| character.is_alphanumeric() || character == '_';
    let before = text[..at].chars().next_back();
    let after = text[at + length..].chars().next();
    !before.is_some_and(is_part) && !after.is_some_and(is_part)
}

fn harness_jdk_types() -> &'static HashSet<String> {
    static TYPES: OnceLock<HashSet<String>> = OnceLock::new();
    TYPES.get_or_init(|| {
        let listed = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/integrationtest/jdk/files.txt"
        ))
        .expect("the harness JDK's file list is readable");
        listed
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
            .filter_map(|line| line.split_once('/').map(|(_, path)| path))
            .map(|path| path.trim_end_matches(".java").to_owned())
            .collect()
    })
}

/// `expected` and `actual` line by line, each line kept (` `), only
/// expected (`-`) or only answered (`+`).
fn line_diff(expected: &str, actual: &str) -> String {
    let (old, new): (Vec<&str>, Vec<&str>) = (expected.lines().collect(), actual.lines().collect());
    let mut common = vec![vec![0usize; new.len() + 1]; old.len() + 1];
    for i in (0..old.len()).rev() {
        for j in (0..new.len()).rev() {
            common[i][j] = if old[i] == new[j] {
                common[i + 1][j + 1] + 1
            } else {
                common[i + 1][j].max(common[i][j + 1])
            };
        }
    }
    let (mut i, mut j, mut diff) = (0, 0, String::new());
    while i < old.len() || j < new.len() {
        if i < old.len() && j < new.len() && old[i] == new[j] {
            diff.push_str(&format!("  {}\n", old[i]));
            (i, j) = (i + 1, j + 1);
        } else if j < new.len() && (i == old.len() || common[i][j + 1] >= common[i + 1][j]) {
            diff.push_str(&format!("+ {}\n", new[j]));
            j += 1;
        } else {
            diff.push_str(&format!("- {}\n", old[i]));
            i += 1;
        }
    }
    diff
}

/// A list as jdtls packs it, for the tests below.
#[cfg(test)]
fn jdtls_list(items: Value, edit_range: Value) -> String {
    json!({
        "isIncomplete": false,
        "itemDefaults": {
            "data": {"completionKinds": [3]},
            "editRange": {"insert": edit_range, "replace": edit_range},
            "insertTextFormat": 2,
            "insertTextMode": 2,
        },
        "items": items,
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> Fixture {
        Fixture::parse("//- /Foo.java\nclass Foo {\n    boolean ready;\n    void m() { is$0 }\n}\n")
    }

    fn range() -> Value {
        json!({"start": {"line": 2, "character": 15}, "end": {"line": 2, "character": 17}})
    }

    fn jdtls_item(label: &str, request: &str, proposal: &str, sort: &str, text: &str) -> Value {
        json!({
            "label": label, "kind": 2, "sortText": sort, "filterText": label,
            "insertText": label, "textEditText": text,
            "labelDetails": {"detail": "()", "description": "boolean"},
            "detail": format!("Foo.{label}() : boolean"),
            "command": {"title": "", "command": "java.completion.onDidSelect",
                        "arguments": [request, proposal]},
            "data": {"rid": request, "pid": proposal},
        })
    }

    #[test]
    fn what_only_jdtls_keeps_for_itself_is_no_difference() {
        let jdtls = jdtls_list(
            json!([
                jdtls_item("isReady", "582", "0", "999999979", "isReady()"),
                jdtls_item("isEmpty", "582", "1", "999999990", "isEmpty()"),
            ]),
            range(),
        );
        // Another server: its own ids, ranking numbers and no command, each
        // item carrying its edit instead of the list's defaults.
        let item = |label: &str, sort: &str| {
            json!({
                "label": label, "kind": 2, "sortText": sort,
                "labelDetails": {"detail": "()", "description": "boolean"},
                "detail": format!("Foo.{label}() : boolean"),
                "insertTextFormat": 2,
                "textEdit": {"newText": format!("{label}()$0"), "insert": range(), "replace": range()},
                "data": {"index": 7},
            })
        };
        let other =
            json!({"isIncomplete": true, "items": [item("isEmpty", "b"), item("isReady", "a")]});
        assert_eq!(
            difference(&jdtls, &other.to_string(), &fixture(), false),
            None
        );
    }

    #[test]
    fn what_the_user_sees_or_gets_is_a_difference() {
        let jdtls = jdtls_list(
            json!([
                jdtls_item("isReady", "1", "0", "1", "isReady()"),
                jdtls_item("isEmpty", "1", "1", "2", "isEmpty()"),
            ]),
            range(),
        );
        let wrong_text = jdtls_list(
            json!([
                jdtls_item("isReady", "1", "0", "1", "isReady"),
                jdtls_item("isEmpty", "1", "1", "2", "isEmpty()"),
            ]),
            range(),
        );
        let wrong_order = jdtls_list(
            json!([
                jdtls_item("isReady", "1", "0", "2", "isReady()"),
                jdtls_item("isEmpty", "1", "1", "1", "isEmpty()"),
            ]),
            range(),
        );
        let missing = jdtls_list(
            json!([jdtls_item("isReady", "1", "0", "1", "isReady()")]),
            range(),
        );
        for other in [wrong_text, wrong_order, missing] {
            let diff = difference(&jdtls, &other, &fixture(), false).expect("a difference");
            assert!(diff.lines().any(|line| line.starts_with('-')), "{diff}");
        }
    }

    #[test]
    fn an_unordered_compare_frees_the_order_and_nothing_else() {
        let is_ready = || jdtls_item("isReady", "1", "0", "1", "isReady()");
        let is_empty = |sort: &str| jdtls_item("isEmpty", "1", "1", sort, "isEmpty()");
        let expected = jdtls_list(json!([is_ready(), is_empty("2")]), range());
        let reordered = jdtls_list(json!([is_ready(), is_empty("0")]), range());
        assert!(difference(&expected, &reordered, &fixture(), false).is_some());
        assert_eq!(
            unordered_difference(&expected, &reordered, &fixture(), false),
            None
        );

        let changed = jdtls_item("isEmpty", "1", "1", "0", "isEmpty");
        let extra = jdtls_item("isBlank", "1", "2", "3", "isBlank()");
        let mut cut_short: Value = serde_json::from_str(&expected).expect("JSON");
        cut_short["isIncomplete"] = json!(true);
        for wrong in [
            json!([is_ready()]),
            json!([is_ready(), changed]),
            json!([is_ready(), is_empty("2"), is_empty("2")]),
            json!([is_ready(), is_empty("2"), extra]),
        ] {
            let wrong = jdtls_list(wrong, range());
            for expected in [&expected, &cut_short.to_string()] {
                let found = unordered_difference(expected, &wrong, &fixture(), false);
                assert!(found.is_some(), "{wrong}");
            }
        }
    }

    #[test]
    fn an_import_or_a_command_is_compared_after_resolve() {
        let mut with_import = jdtls_item("isReady", "1", "0", "1", "isReady()");
        with_import["additionalTextEdits"] =
            json!([{"range": range(), "newText": "import a.B;\n"}]);
        let mut with_hints = jdtls_item("isReady", "1", "0", "1", "isReady()");
        with_hints["command"] =
            json!({"title": "", "command": "editor.action.triggerParameterHints"});
        let plain = jdtls_list(
            json!([jdtls_item("isReady", "1", "0", "1", "isReady()")]),
            range(),
        );
        for other in [with_import, with_hints] {
            let other = jdtls_list(json!([other]), range());
            assert!(difference(&plain, &other, &fixture(), false).is_some());
        }
    }

    #[test]
    fn a_tab_stop_is_written_one_way() {
        assert_eq!(snippet_text("foo(${1:x})${0}"), "foo(${1:x})");
        assert_eq!(snippet_text("foo($1)$0"), "foo($1)");
        assert_eq!(snippet_text("{\n\t${0}\n}"), "{\n\t$0\n}");
    }

    #[test]
    fn a_type_outside_the_harness_jdk_and_the_fixture_is_left_out() {
        let fixture = fixture();
        let world = World::of(&fixture, false);
        let class = |detail: &str| json!({"label": "X", "kind": 7, "detail": detail});
        assert!(!world.holds(&class("sun.nio.cs.ISO_8859_1")));
        assert!(world.holds(&class("java.lang.String")));
        assert!(
            world.holds(&class("java.util.Map.Entry")) == world.jdk_types.contains("java/util/Map")
        );
        assert!(world.holds(&class("Foo")));
        assert!(world.holds(&json!({"label": "isReady", "kind": 2, "detail": "x.y.Z"})));
        assert!(!world.holds(&json!({"label": "com.sun.nio", "kind": 9})));
        assert!(world.holds(&json!({"label": "java.lang", "kind": 9})));
    }

    #[test]
    fn a_cut_short_answer_does_not_miss_what_ranks_below_its_end() {
        let jdtls = json!({
            "isIncomplete": true,
            "items": [jdtls_item("isReady", "1", "0", "1", "isReady()")],
        });
        let longer = jdtls_list(
            json!([
                jdtls_item("isReady", "1", "0", "1", "isReady()"),
                jdtls_item("isEmpty", "1", "1", "2", "isEmpty()"),
            ]),
            range(),
        );
        let jdtls = jdtls.to_string().replace(
            "\"items\"",
            &format!(
                "\"itemDefaults\":{},\"items\"",
                json!({"editRange": {"insert": range(), "replace": range()}, "insertTextFormat": 2})
            ),
        );
        assert_eq!(difference(&jdtls, &longer, &fixture(), false), None);
        let reordered = jdtls_list(
            json!([
                jdtls_item("isReady", "1", "0", "2", "isReady()"),
                jdtls_item("isEmpty", "1", "1", "1", "isEmpty()"),
            ]),
            range(),
        );
        assert!(
            difference(&jdtls, &reordered, &fixture(), false).is_some(),
            "ranked above its end"
        );
    }

    #[test]
    fn a_constructor_is_as_far_away_as_its_type() {
        let fixture = fixture();
        let world = World::of(&fixture, false);
        let constructor = |detail: &str| json!({"label": "X", "kind": 4, "detail": detail});
        assert_eq!(
            constructed_type("java.lang.StringBuffer.StringBuffer(String str)"),
            "java.lang.StringBuffer"
        );
        assert!(world.holds(&constructor("java.lang.String.String(String original)")));
        assert!(!world.holds(&constructor("sun.nio.cs.ISO_8859_1.ISO_8859_1()")));
    }

    #[test]
    fn a_cut_short_answer_only_misses_types_that_rank_no_better_than_its_worst() {
        let item = |label: &str, kind: u64, sort: &str| {
            json!({"label": label, "kind": kind, "sortText": sort, "textEditText": label})
        };
        let list = |items: Vec<Value>, incomplete: bool| {
            json!({"isIncomplete": incomplete, "itemDefaults": {"editRange": {"insert": range(), "replace": range()}}, "items": items}).to_string()
        };
        let jdtls = list(vec![item("Ab", 7, "1"), item("snip", 15, "9")], true);
        // A type that ranks no better than jdtls's worst is what its cut hid.
        let deeper = list(
            vec![item("Ab", 7, "1"), item("Ac", 7, "2"), item("snip", 15, "9")],
            false,
        );
        assert_eq!(difference(&jdtls, &deeper, &fixture(), false), None);
        // A type that ranks better, or a snippet it lacks among what it lists,
        // is a difference.
        let before = list(
            vec![item("Aa", 7, "0"), item("Ab", 7, "1"), item("snip", 15, "9")],
            false,
        );
        assert!(difference(&jdtls, &before, &fixture(), false).is_some());
        let snippet = list(
            vec![item("Ab", 7, "1"), item("more", 15, "5"), item("snip", 15, "9")],
            false,
        );
        assert!(difference(&jdtls, &snippet, &fixture(), false).is_some());
    }

    #[test]
    fn two_items_that_read_alike_are_told_apart_by_their_qualified_name() {
        let constructor = |detail: &str, sort: &str| {
            json!({
                "label": "String", "kind": 4, "sortText": sort, "textEditText": "String()",
                "detail": detail,
            })
        };
        let list = |items: Vec<Value>, incomplete: bool| {
            json!({"isIncomplete": incomplete, "itemDefaults": {"editRange": {"insert": range(), "replace": range()}}, "items": items}).to_string()
        };
        // jdtls's cut ends with `java.lang.String()`; the other server also
        // lists the constructor of another `String`, which reads the same on
        // its first line and which jdtls's cut left out.
        let jdtls = list(vec![constructor("java.lang.String.String()", "1")], true);
        let other = list(
            vec![
                constructor("java.lang.String.String()", "1"),
                constructor("com.sun.org.apache.xpath.internal.operations.String.String()", "2"),
            ],
            false,
        );
        assert_eq!(difference(&jdtls, &other, &fixture(), false), None);
        // Where jdtls was not cut short, the same extra item is a difference.
        let whole = list(vec![constructor("java.lang.String.String()", "1")], false);
        assert!(difference(&whole, &other, &fixture(), false).is_some());
        // The same name with another detail inside the cut is still seen.
        let wrong = list(vec![constructor("java.lang.StringX.String()", "1")], false);
        assert!(difference(&jdtls, &wrong, &fixture(), false).is_some());
    }

    const GARBLED: &str = "Returns .`true}if the string is `[empty}or contains\nonly](<library>/java.base/java/lang/String.java)[white space}codepoints,\notherwise](<library>/java.base/java/lang/Character.java)`false`\n\n* **Returns:**\n  * \n* **Since:**\n  * 11";
    const CORRECT: &str = "Returns `true` if the string is [empty](<library>/java.base/java/lang/String.java) or contains only [white space](<library>/java.base/java/lang/Character.java) codepoints, otherwise `false`.\n\n* **Returns:**\n  * `true` if the string is empty\n* **Since:**\n  * 11";

    fn documented(documentation: &str, detail: &str) -> String {
        let mut item = jdtls_item("isReady", "1", "0", "1", "isReady()");
        item["detail"] = json!(detail);
        item["documentation"] = json!({"kind": "markdown", "value": documentation});
        jdtls_list(json!([item]), range())
    }

    #[test]
    fn the_acknowledged_inline_return_garble_is_no_difference_for_the_same_words() {
        let jdtls = documented(GARBLED, "Foo.isReady() : boolean");
        let javak = documented(CORRECT, "Foo.isReady() : boolean");
        assert_eq!(difference(&jdtls, &javak, &fixture(), false), None);
    }

    #[test]
    fn the_garble_of_a_return_tag_on_two_lines_is_no_difference_for_the_same_words() {
        let jdtls = documented(
            "Returns an unmodifiable set of the .access flags}for this class, possibly empty\n\n* **Returns:**\n  * an unmodifiable set of the\n* **Since:**\n  * 20",
            "Foo.isReady() : boolean",
        );
        let javak = documented(
            "Returns an unmodifiable set of the [access flags](<library>/java.base/java/lang/reflect/AccessFlag.java) for this class, possibly empty.\n\n* **Returns:**\n  * an unmodifiable set of the access flags for this class, possibly empty\n* **Since:**\n  * 20",
            "Foo.isReady() : boolean",
        );
        assert_eq!(difference(&jdtls, &javak, &fixture(), false), None);
        let other_word = documented(
            "Returns an unmodifiable set of the [access flags](<library>/x.java) for this type, possibly empty.\n\n* **Returns:**\n  * an unmodifiable set of the access flags for this type, possibly empty\n* **Since:**\n  * 20",
            "Foo.isReady() : boolean",
        );
        assert!(difference(&jdtls, &other_word, &fixture(), false).is_some());
    }

    #[test]
    fn only_the_acknowledged_garble_is_hidden() {
        let jdtls = documented(GARBLED, "Foo.isReady() : boolean");
        // A different word in the garbled doc's paragraph.
        let other_word = documented(
            &CORRECT.replace("otherwise", "else"),
            "Foo.isReady() : boolean",
        );
        // Raw tags are not the same words.
        let raw = documented(
            "Returns {@code true} if the string is {@linkplain #isEmpty empty} or contains only {@linkplain Character#isWhitespace(int) white space} codepoints, otherwise {@code false}.",
            "Foo.isReady() : boolean",
        );
        // Another line of the same item.
        let other_detail = documented(CORRECT, "Foo.isReady() : int");
        for other in [other_word, raw, other_detail] {
            assert!(
                difference(&jdtls, &other, &fixture(), false).is_some(),
                "{other}"
            );
        }
        // A well-formed documentation that differs is not the garble.
        let plain = documented(
            "Returns `true` if ready.\n\n* **Returns:**\n  * `true`",
            "Foo.isReady() : boolean",
        );
        let changed = documented(
            "Returns `true` if not ready.\n\n* **Returns:**\n  * `true`",
            "Foo.isReady() : boolean",
        );
        assert!(difference(&plain, &changed, &fixture(), false).is_some());
        // The garble in what is answered, not in jdtls's, is a difference.
        assert!(
            difference(
                &documented(CORRECT, "Foo.isReady() : boolean"),
                &jdtls,
                &fixture(),
                false
            )
            .is_some()
        );
    }
}
