//! A Java completion list as jdtls sends it to a client that reads LSP
//! 3.17's list defaults: the range every item replaces said once
//! (`itemDefaults.editRange`), each item's text alone (`textEditText`),
//! and what is slow to compute or long to send — documentation, the import
//! an item adds — left to `completionItem/resolve`.
//!
//! lsp-types 0.94 has no field for either, so the list leaves the backend
//! in its typed form, every item's edit an insert-and-replace edit, and
//! [`shape`] rewrites it on its way out ([`super::service`]): an edit over
//! the default range becomes `textEditText`.
//!
//! What resolve fills in is kept for the latest list only, as jdtls keeps
//! its own: an item of an older list resolves to itself. Resolve also
//! gives the item its edit back whole, as jdtls answers it: the client
//! sends the item as it got it, and its `textEditText` is a field
//! lsp-types drops on the way in, which would leave only the bare
//! `insertText` to write.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use tower_lsp::lsp_types::{
    ClientCapabilities, Command, CompletionItem, CompletionTextEdit, Documentation,
    InsertTextFormat, InsertTextMode, Range, TextEdit,
};

/// The command jdtls attaches to every item: a client runs it once the
/// item is chosen, which tells the server what was picked.
pub const ON_DID_SELECT: &str = "java.completion.onDidSelect";

/// What resolving an item adds to it.
#[derive(Default)]
struct Deferred {
    documentation: Option<Documentation>,
    additional_text_edits: Option<Vec<TextEdit>>,
    /// The item's edit, its text a snippet as the list defaults read it.
    text_edit: Option<CompletionTextEdit>,
}

/// The latest list: its id, the range its items replace by default, and
/// what each of its items resolves to.
struct Latest {
    rid: u64,
    defaults: Value,
    items: Vec<Deferred>,
}

/// The lists sent, numbered as jdtls numbers them (`rid`), and the latest
/// one's deferred parts.
#[derive(Default)]
pub struct Lists {
    next: AtomicU64,
    latest: Mutex<Option<Latest>>,
}

/// Whether the client reads a list the way jdtls writes it for VS Code:
/// default edit ranges, and documentation and imports resolved later.
pub fn client_reads_defaults(capabilities: &ClientCapabilities) -> bool {
    let Some(completion) = capabilities
        .text_document
        .as_ref()
        .and_then(|document| document.completion.as_ref())
    else {
        return false;
    };
    let defaults = completion
        .completion_list
        .as_ref()
        .and_then(|list| list.item_defaults.as_ref())
        .is_some_and(|defaults| defaults.iter().any(|name| name == "editRange"));
    let resolves = completion
        .completion_item
        .as_ref()
        .and_then(|item| item.resolve_support.as_ref())
        .is_some_and(|support| {
            ["documentation", "additionalTextEdits"]
                .iter()
                .all(|property| support.properties.iter().any(|known| known == property))
        });
    defaults && resolves
}

impl Lists {
    /// Numbers `items` as one list replacing `insert` (or `replace`, where
    /// the client replaces) by default, keeps their imports and their
    /// documentation (but where `eager` says it is sent with the list) for
    /// resolve, and gives each the `data` and command jdtls gives it.
    pub fn defer(
        &self,
        items: &mut [CompletionItem],
        eager: &[bool],
        insert: Range,
        replace: Range,
    ) {
        let rid = self.next.fetch_add(1, Ordering::Relaxed);
        let mut deferred = Vec::with_capacity(items.len());
        for (pid, item) in items.iter_mut().enumerate() {
            let eager = eager.get(pid).copied().unwrap_or(false);
            deferred.push(Deferred {
                documentation: if eager {
                    None
                } else {
                    item.documentation.take()
                },
                additional_text_edits: item.additional_text_edits.take(),
                text_edit: item.text_edit.clone().map(|mut edit| {
                    if item.insert_text_format != Some(InsertTextFormat::SNIPPET) {
                        let text = match &mut edit {
                            CompletionTextEdit::Edit(edit) => &mut edit.new_text,
                            CompletionTextEdit::InsertAndReplace(edit) => &mut edit.new_text,
                        };
                        *text = escaped(text);
                    }
                    edit
                }),
            });
            let (rid, pid) = (rid.to_string(), pid.to_string());
            item.data = Some(json!({"rid": rid, "pid": pid}));
            item.command = Some(Command {
                title: String::new(),
                command: ON_DID_SELECT.to_owned(),
                arguments: Some(vec![Value::String(rid), Value::String(pid)]),
            });
        }
        let defaults = json!({
            "editRange": {"insert": insert, "replace": replace},
            "insertTextFormat": 2,
            "insertTextMode": 2,
        });
        *self
            .latest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Latest {
            rid,
            defaults,
            items: deferred,
        });
    }

    /// `item` with what was deferred of it, where it is of the latest list.
    pub fn resolve(&self, mut item: CompletionItem) -> CompletionItem {
        let Some((rid, pid)) = ids(item.data.as_ref()) else {
            return item;
        };
        let latest = self
            .latest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(deferred) = latest
            .as_ref()
            .filter(|latest| latest.rid == rid)
            .and_then(|latest| latest.items.get(pid))
        else {
            return item;
        };
        if item.documentation.is_none() {
            item.documentation.clone_from(&deferred.documentation);
        }
        if item.additional_text_edits.is_none() {
            item.additional_text_edits
                .clone_from(&deferred.additional_text_edits);
        }
        if item.text_edit.is_none() && deferred.text_edit.is_some() {
            item.text_edit.clone_from(&deferred.text_edit);
            item.insert_text_format = Some(InsertTextFormat::SNIPPET);
            item.insert_text_mode = Some(InsertTextMode::ADJUST_INDENTATION);
        }
        item
    }

    /// The list defaults of list `rid`, while it is the latest.
    pub fn defaults(&self, rid: u64) -> Option<Value> {
        let latest = self
            .latest
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        latest
            .as_ref()
            .filter(|latest| latest.rid == rid)
            .map(|latest| latest.defaults.clone())
    }
}

/// The list and item ids an item's `data` carries.
fn ids(data: Option<&Value>) -> Option<(u64, usize)> {
    let data = data?;
    let rid = data.get("rid")?.as_str()?.parse().ok()?;
    let pid = data.get("pid")?.as_str()?.parse().ok()?;
    Some((rid, pid))
}

/// The list id a completion answer's items carry, if it is a deferred list.
pub fn list_id(result: &Value) -> Option<u64> {
    let first = result.get("items")?.as_array()?.first()?;
    ids(first.get("data")).map(|(rid, _)| rid)
}

/// A typed completion list rewritten with its `defaults`: an item's edit
/// over the default range becomes its `textEditText`, and a snippet's
/// format, which the defaults say, is not said again. A plain item's text
/// is escaped, since the defaults read every text as a snippet.
pub fn shape(mut result: Value, defaults: Value) -> Value {
    let insert = defaults["editRange"]["insert"].clone();
    let replace = defaults["editRange"]["replace"].clone();
    if let Some(items) = result.get_mut("items").and_then(Value::as_array_mut) {
        for item in items {
            let Some(item) = item.as_object_mut() else {
                continue;
            };
            let snippet = item
                .remove("insertTextFormat")
                .is_some_and(|format| format == 2);
            let escape = |text: &str| {
                if snippet {
                    text.to_owned()
                } else {
                    escaped(text)
                }
            };
            if let Some(text) = item.get("insertText").and_then(Value::as_str).map(escape) {
                item.insert("insertText".to_owned(), Value::String(text));
            }
            let Some(edit) = item.get_mut("textEdit").and_then(Value::as_object_mut) else {
                continue;
            };
            if let Some(text) = edit.get("newText").and_then(Value::as_str).map(escape) {
                edit.insert("newText".to_owned(), Value::String(text));
            }
            let over_default =
                edit.get("insert") == Some(&insert) && edit.get("replace") == Some(&replace);
            if over_default
                && let Some(Value::Object(mut edit)) = item.remove("textEdit")
                && let Some(text) = edit.remove("newText")
            {
                item.insert("textEditText".to_owned(), text);
            }
        }
    }
    if let Some(list) = result.as_object_mut() {
        list.insert("itemDefaults".to_owned(), defaults);
    }
    result
}

/// `text` as a snippet that writes it: `$`, `}` and `\` escaped.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        if matches!(character, '$' | '}' | '\\') {
            out.push('\\');
        }
        out.push(character);
    }
    out
}

#[cfg(test)]
#[path = "completion_list_tests.rs"]
mod tests;
