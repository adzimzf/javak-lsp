//! The request kinds a case can ask, and how each answer is written down.
//!
//! An answer is written down as the server's own JSON response, on one
//! line, keys in name order, a completion's items as resolved. Only the
//! temporary workspace the fixture was written to is masked, as `file:///`:
//! it is a new directory every run. A completion is compared as an editor
//! uses it ([`Kind::difference`]); diagnostics as a set, in any order; every
//! other answer as it was sent.

use serde_json::{Value, json};

use super::fixture::Fixture;
use super::server::{OnError, Session};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Definition,
    TypeDefinition,
    Implementation,
    References,
    DocumentHighlight,
    Completion,
    Hover,
    SignatureHelp,
    PrepareRename,
    /// The new name is `renamed`, or `Renamed` where the old one starts
    /// with a capital.
    Rename,
    DocumentSymbol,
    FoldingRange,
    /// The query is the identifier under the cursor.
    WorkspaceSymbol,
    /// Every diagnostic of the cursor's file, pulled; the cursor itself is
    /// not used.
    Diagnostics,
    Declaration,
    /// Asked for the selection `$0`…`$1`, or the empty range at `$0`, with
    /// no diagnostics in its context.
    CodeAction,
    /// The whole file, or the selection `$0`…`$1` when the case has one.
    Formatting,
    /// The whole file.
    InlayHint,
    CodeLens,
    /// Prepared at the cursor, then the calls into and out of the first
    /// item.
    CallHierarchy,
    /// Prepared at the cursor, then the supertypes and subtypes of the
    /// first item.
    TypeHierarchy,
    SemanticTokens,
    SelectionRange,
}

impl Kind {
    fn method(self) -> &'static str {
        match self {
            Self::Definition => "textDocument/definition",
            Self::TypeDefinition => "textDocument/typeDefinition",
            Self::Implementation => "textDocument/implementation",
            Self::References => "textDocument/references",
            Self::DocumentHighlight => "textDocument/documentHighlight",
            Self::Completion => "textDocument/completion",
            Self::Hover => "textDocument/hover",
            Self::SignatureHelp => "textDocument/signatureHelp",
            Self::PrepareRename => "textDocument/prepareRename",
            Self::Rename => "textDocument/rename",
            Self::DocumentSymbol => "textDocument/documentSymbol",
            Self::FoldingRange => "textDocument/foldingRange",
            Self::WorkspaceSymbol => "workspace/symbol",
            Self::Diagnostics => "textDocument/diagnostic",
            Self::Declaration => "textDocument/declaration",
            Self::CodeAction => "textDocument/codeAction",
            Self::Formatting => "textDocument/formatting",
            Self::InlayHint => "textDocument/inlayHint",
            Self::CodeLens => "textDocument/codeLens",
            Self::CallHierarchy => "textDocument/prepareCallHierarchy",
            Self::TypeHierarchy => "textDocument/prepareTypeHierarchy",
            Self::SemanticTokens => "textDocument/semanticTokens/full",
            Self::SelectionRange => "textDocument/selectionRange",
        }
    }

    fn params(self, session: &Session, fixture: &Fixture) -> Value {
        let cursor = &fixture.cursor;
        let document = json!({"uri": session.uri(&cursor.path)});
        let position = json!({"line": cursor.line, "character": cursor.character});
        let end = fixture.selection_end.as_ref().unwrap_or(cursor);
        let selection = json!({
            "start": position,
            "end": {"line": end.line, "character": end.character},
        });
        let options = json!({"tabSize": 4, "insertSpaces": false});
        match self {
            Self::DocumentSymbol
            | Self::FoldingRange
            | Self::Diagnostics
            | Self::CodeLens
            | Self::SemanticTokens => {
                json!({"textDocument": document})
            }
            Self::CodeAction => json!({
                "textDocument": document,
                "range": selection,
                "context": {"diagnostics": []},
            }),
            Self::Formatting if fixture.selection_end.is_some() => json!({
                "textDocument": document,
                "range": selection,
                "options": options,
            }),
            Self::Formatting => json!({"textDocument": document, "options": options}),
            Self::InlayHint => json!({
                "textDocument": document,
                "range": {
                    "start": {"line": 0, "character": 0},
                    "end": {"line": fixture.line_count(&cursor.path), "character": 0},
                },
            }),
            Self::SelectionRange => json!({"textDocument": document, "positions": [position]}),
            Self::WorkspaceSymbol => json!({"query": fixture.word_at_cursor()}),
            Self::References => json!({
                "textDocument": document,
                "position": position,
                "context": {"includeDeclaration": true},
            }),
            Self::Rename => json!({
                "textDocument": document,
                "position": position,
                "newName": new_name(&fixture.word_at_cursor()),
            }),
            _ => json!({"textDocument": document, "position": position}),
        }
    }

    /// A server says "this cannot be renamed" with an error as often as
    /// with `null`; for the two rename requests both read as nothing.
    fn on_error(self) -> OnError {
        match self {
            Self::Definition
            | Self::TypeDefinition
            | Self::Implementation
            | Self::References
            | Self::DocumentHighlight
            | Self::Completion
            | Self::Hover
            | Self::SignatureHelp
            | Self::DocumentSymbol
            | Self::FoldingRange
            | Self::WorkspaceSymbol
            | Self::Diagnostics => OnError::Panic,
            // Renaming says "cannot" with an error; the rest are requests a
            // server may not serve at all, which reads as nothing.
            _ => OnError::AnswerNothing,
        }
    }

    /// The method that range formatting is asked with instead.
    fn method_for(self, fixture: &Fixture) -> &'static str {
        match self {
            Self::Formatting if fixture.selection_end.is_some() => "textDocument/rangeFormatting",
            _ => self.method(),
        }
    }

    /// Asks the request at the fixture's cursor and writes the answer down
    /// as the server sent it: its JSON on one line, with only the temporary
    /// workspace the case was written to spelled as `file:///`
    /// ([`Session::masked`]), so the same case reads the same on every run.
    pub(super) async fn ask(
        self,
        session: &mut Session,
        fixture: &Fixture,
        settles: Settles,
    ) -> String {
        let params = self.params(session, fixture);
        let settled = |answer: &Value| match settles {
            Settles::Immediately => true,
            Settles::WhenAnswered => has_content(answer),
        };
        let answer = if matches!(self, Self::Diagnostics)
            && reads_what_was_pushed(session.is_child(), session.pulls_diagnostics())
        {
            // Another server may only push them: what it last published.
            session
                .pushed_diagnostics(&fixture.cursor.path, |answer| {
                    matches!(settles, Settles::Immediately) || has_content(answer)
                })
                .await
        } else {
            session
                .request_until(self.method_for(fixture), params, self.on_error(), settled)
                .await
        };
        let answer = match self {
            Self::CallHierarchy => {
                hierarchy(
                    session,
                    &answer,
                    "callHierarchy",
                    ["incomingCalls", "outgoingCalls"],
                )
                .await
            }
            Self::TypeHierarchy => {
                hierarchy(
                    session,
                    &answer,
                    "typeHierarchy",
                    ["supertypes", "subtypes"],
                )
                .await
            }
            _ => answer,
        };
        self.written(session, answer).await
    }

    /// `answer` (a hierarchy already as [`hierarchy`] makes it) written down
    /// the way every harness does, the cases and the benchmark alike: a
    /// completion's items resolved, a diagnostic report as its array, the
    /// temporary workspace masked, on one line.
    pub(super) async fn written(self, session: &mut Session, answer: Value) -> String {
        let answer = match self {
            Self::Completion => {
                let mut list = super::completion::resolved(session, answer).await;
                strip_completion_kinds(&mut list);
                list
            }
            // A pulling server answers with a report, `{"kind":"full",
            // "items":[...]}`; a pushing one (jdtls) sends the array. Both
            // are written down as the array.
            Self::Diagnostics => match answer {
                Value::Object(mut report) if report.contains_key("items") => {
                    report.remove("items").unwrap_or(Value::Null)
                }
                // None is `[]`, whether a server says `null` or nothing.
                Value::Null => json!([]),
                other => other,
            },
            // An empty `detail` is no `detail` (jdtls sends it).
            Self::DocumentSymbol => {
                let mut outline = answer;
                strip_empty_detail(&mut outline);
                outline
            }
            _ => answer,
        };
        let mut answer = answer;
        if matches!(self, Self::Diagnostics) {
            strip_kotlin_diagnostic_data(&mut answer);
        }
        if matches!(self, Self::TypeHierarchy) {
            strip_hierarchy_private(&mut answer);
        }
        session.masked(&answer).to_string() + "\n"
    }

    /// `written`, where the benchmark records it: on a real project a
    /// server with no location says `null` or `[]`, and one with no hover
    /// `null` or empty contents; they are the same nothing
    /// ([`Self::difference_in`] reads them so), so every server's nothing
    /// is recorded as one and the recordings can be diffed as they are. The
    /// cases keep to the exact answer.
    pub(super) fn nothing_alike(self, written: String) -> String {
        let nothing = match self {
            Self::Definition | Self::Declaration | Self::TypeDefinition | Self::Implementation => {
                "[]"
            }
            Self::Hover => "null",
            _ => return written,
        };
        if says_nothing(&written) {
            nothing.to_owned() + "\n"
        } else {
            written
        }
    }

    /// `None` when `actual` answers what `expected` asks, otherwise how the
    /// two differ. A completion is compared as an editor uses it
    /// ([`super::completion`]); every other answer as it was sent.
    pub(super) fn difference(
        self,
        expected: &str,
        actual: &str,
        fixture: &Fixture,
    ) -> Option<String> {
        self.difference_in(expected, actual, fixture, false)
    }

    /// [`Self::difference`], for a fixture that is one file of a real
    /// project (`whole_jdk`): no type or package is left out of a
    /// completion because the harness's JDK lacks it.
    pub(super) fn difference_in(
        self,
        expected: &str,
        actual: &str,
        fixture: &Fixture,
        whole_jdk: bool,
    ) -> Option<String> {
        match self {
            Self::Completion => super::completion::difference(expected, actual, fixture, whole_jdk),
            // jdtls says `"detail":""` where javak-lsp leaves the field out:
            // the same outline.
            Self::DocumentSymbol
                if without_empty_detail(expected) == without_empty_detail(actual) =>
            {
                None
            }
            // A hierarchy item's `data` and its empty `tags` are not compared
            // ([`strip_hierarchy_private`]).
            Self::TypeHierarchy | Self::CallHierarchy if same_hierarchy(expected, actual) => None,
            // On a real project jdtls answers "nothing" as `[]` (an array's
            // `length`) or `{"contents":""}` where javak-lsp says `null`:
            // the same nothing. The cases keep to the exact answer.
            Self::Definition
            | Self::Declaration
            | Self::TypeDefinition
            | Self::Implementation
            | Self::Hover
                if whole_jdk && says_nothing(expected) && says_nothing(actual) =>
            {
                None
            }
            Self::Definition | Self::Declaration | Self::TypeDefinition
                if builtins_answered_by_their_source(expected, actual) =>
            {
                None
            }
            Self::Diagnostics
                if diagnostic_set(expected)
                    .is_some_and(|expected| diagnostic_set(actual) == Some(expected)) =>
            {
                None
            }
            // The LSP gives the implementations and the references in no
            // fixed order: a set of locations (duplicates still count).
            Self::Implementation | Self::References
                if location_multiset(expected)
                    .is_some_and(|expected| location_multiset(actual) == Some(expected)) =>
            {
                None
            }
            // A workspace edit has two shapes in the LSP, `changes` and
            // `documentChanges`: the same edits in either shape agree.
            Self::Rename
                if workspace_edits(expected)
                    .is_some_and(|expected| workspace_edits(actual) == Some(expected)) =>
            {
                None
            }
            _ => (expected != actual).then(|| {
                format!(
                    "  expected:\n{}  answered:\n{}",
                    super::cases::indented(expected),
                    super::cases::indented(actual)
                )
            }),
        }
    }
}

/// The `data` of a Kotlin LSP diagnostic (`diagnosticClass`, the PSI
/// element's class and offsets, its own `diagnosticSource`): the analysis's
/// internal handle, which no other server can reproduce. Only a `data` that
/// holds a `diagnosticClass` is taken out, and only that field: `code`,
/// `source`, `message` and `range` stay. jdtls's `data` is not touched.
fn strip_kotlin_diagnostic_data(answer: &mut Value) {
    let Some(items) = answer.as_array_mut() else {
        return;
    };
    for item in items {
        let private = item
            .get("data")
            .is_some_and(|data| data.get("diagnosticClass").is_some());
        if private && let Some(fields) = item.as_object_mut() {
            fields.remove("data");
        }
    }
}

/// A hierarchy answer without, on every item, the server's `data` and an
/// empty `tags`. A type hierarchy answers `{"items", "subtypes",
/// "supertypes"}`; a call hierarchy `{"items", "incomingCalls" (each with a
/// `from` item), "outgoingCalls" (each with a `to` item)}`. `data` is opaque
/// server state the client only sends back (jdtls's embeds the recorder's JDK
/// path and javadoc URL, so it is not portable, and javak-lsp's is its own);
/// `"tags":[]` is sent on every item by jdtls and cannot be written by
/// javak-lsp's protocol types. Only those two are taken out: a non-empty
/// `tags`, `name`, `kind`, `detail`, `uri`, `range`, `selectionRange` and
/// `fromRanges` stay compared.
fn strip_hierarchy_private(answer: &mut Value) {
    for (key, wrapper) in [
        ("items", None),
        ("subtypes", None),
        ("supertypes", None),
        ("incomingCalls", Some("from")),
        ("outgoingCalls", Some("to")),
    ] {
        let Some(entries) = answer.get_mut(key).and_then(Value::as_array_mut) else {
            continue;
        };
        for entry in entries {
            let item = match wrapper {
                Some(field) => entry.get_mut(field),
                None => Some(entry),
            };
            let Some(fields) = item.and_then(Value::as_object_mut) else {
                continue;
            };
            fields.remove("data");
            if fields
                .get("tags")
                .and_then(Value::as_array)
                .is_some_and(Vec::is_empty)
            {
                fields.remove("tags");
            }
        }
    }
}

/// Whether two written hierarchy answers are equal once
/// [`strip_hierarchy_private`] has been applied to both.
fn same_hierarchy(expected: &str, actual: &str) -> bool {
    let (Ok(mut expected), Ok(mut actual)) = (
        serde_json::from_str::<Value>(expected.trim()),
        serde_json::from_str::<Value>(actual.trim()),
    ) else {
        return false;
    };
    strip_hierarchy_private(&mut expected);
    strip_hierarchy_private(&mut actual);
    expected == actual
}

/// Where the Kotlin LSP has no sources for the stdlib of a Gradle project it
/// answers a definition of `Boolean`, `String`, `List`… with a place in its
/// own binary description of the builtins (`util-8.jar!/kotlin/
/// kotlin.kotlin_builtins`, named `<library>/util-8.jar/…` as
/// [`super::server`] names it), at an offset of that file. javak-lsp has the
/// sources and points at the declaration in the stdlib's own file. The two
/// are the same answer when each location is equal, or the expected one is
/// in a `.kotlin_builtins` file and the actual one in a `<library>/
/// kotlin-stdlib-…` file: only that range is not compared.
fn builtins_answered_by_their_source(expected: &str, actual: &str) -> bool {
    let (Ok(Value::Array(expected)), Ok(Value::Array(actual))) = (
        serde_json::from_str::<Value>(expected.trim()),
        serde_json::from_str::<Value>(actual.trim()),
    ) else {
        return false;
    };
    let uri = |location: &Value| location["uri"].as_str().unwrap_or_default().to_owned();
    expected.len() == actual.len()
        && expected.iter().zip(&actual).all(|(expected, actual)| {
            expected == actual
                || (uri(expected).ends_with(".kotlin_builtins")
                    && uri(actual).starts_with("<library>/kotlin-stdlib-"))
        })
        && expected
            .iter()
            .any(|location| uri(location).ends_with(".kotlin_builtins"))
}

/// Whether an answer is `null`, `[]` or a hover with empty contents.
fn says_nothing(answer: &str) -> bool {
    match serde_json::from_str::<Value>(answer.trim()) {
        Ok(Value::Null) => true,
        Ok(Value::Array(items)) => items.is_empty(),
        Ok(Value::Object(fields)) => {
            fields.len() == 1
                && fields
                    .get("contents")
                    .is_some_and(|contents| match contents {
                        Value::String(text) => text.is_empty(),
                        Value::Array(parts) => parts.is_empty(),
                        _ => false,
                    })
        }
        _ => false,
    }
}

/// A completion list without `itemDefaults.data.completionKinds`: jdtls's own
/// summary of the kinds in the list, not part of the protocol, so javak-lsp
/// does not send it. An emptied `data` and `itemDefaults` go with it.
fn strip_completion_kinds(list: &mut Value) {
    let Some(defaults) = list.get_mut("itemDefaults").and_then(Value::as_object_mut) else {
        return;
    };
    if let Some(data) = defaults.get_mut("data").and_then(Value::as_object_mut) {
        data.remove("completionKinds");
        if data.is_empty() {
            defaults.remove("data");
        }
    }
    if defaults.is_empty()
        && let Some(list) = list.as_object_mut()
    {
        list.remove("itemDefaults");
    }
}

/// A documentSymbol answer with every empty `detail` left out, at any depth;
/// text that is not JSON is returned as it is.
pub(super) fn without_empty_detail(answer: &str) -> String {
    match serde_json::from_str::<Value>(answer) {
        Ok(mut value) => {
            strip_empty_detail(&mut value);
            value.to_string() + "\n"
        }
        Err(_) => answer.to_owned(),
    }
}

fn strip_empty_detail(value: &mut Value) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(strip_empty_detail),
        Value::Object(fields) => {
            if fields.get("detail").and_then(Value::as_str) == Some("") {
                fields.remove("detail");
            }
            fields.values_mut().for_each(strip_empty_detail);
        }
        _ => {}
    }
}

/// The diagnostics of an answer, in a fixed order: the LSP gives them none,
/// and a server with nothing to report says `null` or `[]` alike. `None`
/// when the text is neither.
fn diagnostic_set(answer: &str) -> Option<Vec<String>> {
    let mut items: Vec<String> = match serde_json::from_str::<Value>(answer).ok()? {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().map(Value::to_string).collect(),
        _ => return None,
    };
    items.sort();
    Some(items)
}

/// The edits of a workspace edit per file, whichever of the two LSP shapes
/// (`changes` or `documentChanges`) holds them, each file's edits in a fixed
/// order. `None` when the text is not a workspace edit with edits.
fn workspace_edits(answer: &str) -> Option<std::collections::BTreeMap<String, Vec<String>>> {
    let edit: Value = serde_json::from_str(answer).ok()?;
    let mut files: std::collections::BTreeMap<String, Vec<String>> =
        std::collections::BTreeMap::new();
    let mut add = |uri: &str, edits: &Value| {
        for edit in edits.as_array().into_iter().flatten() {
            files
                .entry(uri.to_owned())
                .or_default()
                .push(edit.to_string());
        }
    };
    for (uri, edits) in edit
        .get("changes")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        add(uri, edits);
    }
    for change in edit
        .get("documentChanges")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let uri = change
            .pointer("/textDocument/uri")
            .and_then(Value::as_str)?;
        add(uri, change.get("edits").unwrap_or(&Value::Null));
    }
    files.values_mut().for_each(|edits| edits.sort());
    (!files.is_empty()).then_some(files)
}

/// The elements of an answer's list in a fixed order, duplicates kept.
/// `None` when the text is not a list.
fn location_multiset(answer: &str) -> Option<Vec<String>> {
    let Value::Array(items) = serde_json::from_str::<Value>(answer).ok()? else {
        return None;
    };
    let mut items: Vec<String> = items.iter().map(Value::to_string).collect();
    items.sort();
    Some(items)
}

/// Whether an empty answer is the case's answer or the server still
/// reading what was just opened. A case that expects nothing says so, and
/// is asked once instead of for the whole patience.
#[derive(Clone, Copy)]
pub(super) enum Settles {
    Immediately,
    WhenAnswered,
}

/// Whether a server's diagnostics are the last ones it published: one that
/// runs in another process and does not answer `textDocument/diagnostic`
/// (jdtls). The Kotlin LSP is another process too, but it answers the pull,
/// and publishes none for a file it was not asked about: read as pushed,
/// its diagnostics would always be `[]`. The benchmark asks each server the
/// same way (`pulls_diagnostics`).
fn reads_what_was_pushed(is_child: bool, pulls: bool) -> bool {
    is_child && !pulls
}

/// `Renamed` for `Circle`, `renamed` for `area`: a rename keeps the case
/// convention of what it renames.
fn new_name(old_name: &str) -> &'static str {
    let is_type_name = old_name.chars().next().is_some_and(char::is_uppercase);
    if is_type_name { "Renamed" } else { "renamed" }
}

/// `null`, `[]` and an empty completion list are what a server says while
/// it is still reading the workspace.
pub(super) fn has_content(answer: &Value) -> bool {
    match answer {
        Value::Null => false,
        Value::Array(items) => !items.is_empty(),
        Value::Object(fields) => fields
            .get("items")
            .and_then(Value::as_array)
            .is_none_or(|items| !items.is_empty()),
        _ => true,
    }
}

/// One answer, or a list of them, as a list.
fn as_list(answer: &Value) -> Vec<&Value> {
    match answer {
        Value::Null => Vec::new(),
        Value::Array(items) => items.iter().collect(),
        single => vec![single],
    }
}

/// The prepared items of a call or type hierarchy, and for the first one
/// the answer of each of `directions`, as
/// `{"items": [...], "<direction>": [...]}`.
async fn hierarchy(
    session: &mut Session,
    prepared: &Value,
    prefix: &str,
    directions: [&str; 2],
) -> Value {
    let mut answer = json!({"items": prepared.clone()});
    if let Some(item) = as_list(prepared).first().copied().cloned() {
        for direction in directions {
            let found = session
                .request_until(
                    &format!("{prefix}/{direction}"),
                    json!({"item": item}),
                    OnError::AnswerNothing,
                    |_| true,
                )
                .await;
            answer[direction] = found;
        }
    }
    answer
}

#[cfg(test)]
mod tests {
    use super::*;

    fn same(expected: &str, actual: &str) -> bool {
        let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n");
        Kind::Diagnostics
            .difference(expected, actual, &fixture)
            .is_none()
    }

    #[test]
    fn the_benchmark_records_every_nothing_alike() {
        for nothing in ["null\n", "[]\n"] {
            assert_eq!(Kind::Definition.nothing_alike(nothing.to_owned()), "[]\n");
            assert_eq!(
                Kind::TypeDefinition.nothing_alike(nothing.to_owned()),
                "[]\n"
            );
        }
        assert_eq!(
            Kind::Hover.nothing_alike("{\"contents\":\"\"}\n".to_owned()),
            "null\n"
        );
        assert_eq!(Kind::Hover.nothing_alike("[]\n".to_owned()), "null\n");
        // An answer is left as it is, and so is a request whose nothing differs.
        let answer = "[{\"range\":1}]\n";
        assert_eq!(Kind::Definition.nothing_alike(answer.to_owned()), answer);
        assert_eq!(
            Kind::References.nothing_alike("null\n".to_owned()),
            "null\n"
        );
    }

    #[test]
    fn on_a_real_project_every_nothing_is_the_same_nothing() {
        let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n");
        for kind in [Kind::Definition, Kind::Hover] {
            for (a, b) in [("null\n", "[]\n"), ("null\n", "{\"contents\":\"\"}\n")] {
                assert!(kind.difference_in(a, b, &fixture, true).is_none());
                assert!(kind.difference_in(a, b, &fixture, false).is_some());
            }
        }
        assert!(
            Kind::Definition
                .difference_in("null\n", "[1]\n", &fixture, true)
                .is_some()
        );
    }

    /// The LSP gives diagnostics no order, and "none" is `null` or `[]`.
    #[test]
    fn an_empty_detail_of_a_symbol_is_no_detail() {
        let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n");
        let (jdtls, javak) = (
            r#"[{"children":[{"detail":"","name":"b"}],"detail":"","name":"a"}]"#,
            r#"[{"children":[{"name":"b"}],"name":"a"}]"#,
        );
        assert!(
            Kind::DocumentSymbol
                .difference(&format!("{jdtls}\n"), &format!("{javak}\n"), &fixture)
                .is_none()
        );
        let other = r#"[{"children":[{"detail":" : int","name":"b"}],"name":"a"}]"#;
        assert!(
            Kind::DocumentSymbol
                .difference(&format!("{jdtls}\n"), &format!("{other}\n"), &fixture)
                .is_some()
        );
    }

    #[test]
    fn diagnostics_are_a_set_and_none_is_null_or_empty() {
        let (a, b) = (r#"{"code":"1"}"#, r#"{"code":"2"}"#);
        assert!(same(&format!("[{a},{b}]\n"), &format!("[{b},{a}]\n")));
        assert!(same("null\n", "[]\n"));
        assert!(!same(&format!("[{a}]\n"), &format!("[{a},{b}]\n")));
        assert!(!same("null\n", &format!("[{a}]\n")));
    }

    fn loc(line: u32) -> String {
        format!(
            r#"{{"range":{{"end":{{"character":1,"line":{line}}},"start":{{"character":0,"line":{line}}}}},"uri":"file:///A.java"}}"#
        )
    }

    fn same_locations(kind: Kind, expected: &[u32], actual: &[u32]) -> bool {
        let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n");
        let list = |lines: &[u32]| {
            let items: Vec<String> = lines.iter().map(|line| loc(*line)).collect();
            format!("[{}]\n", items.join(","))
        };
        kind.difference(&list(expected), &list(actual), &fixture)
            .is_none()
    }

    #[test]
    fn a_workspace_edit_is_the_same_in_either_shape() {
        let edit = r#"{"newText":"b","range":{"end":{"character":2,"line":1},"start":{"character":1,"line":1}}}"#;
        let changes = format!(r#"{{"changes":{{"file:///A.java":[{edit}]}}}}"#);
        let versioned = format!(
            r#"{{"changes":{{}},"documentChanges":[{{"edits":[{edit}],"textDocument":{{"uri":"file:///A.java","version":null}}}}]}}"#
        );
        assert_eq!(workspace_edits(&changes), workspace_edits(&versioned));
        assert!(workspace_edits(&changes).is_some());
        let moved = changes.replace("\"line\":1", "\"line\":2");
        assert_ne!(workspace_edits(&changes), workspace_edits(&moved));
        assert!(workspace_edits("null").is_none());
    }

    #[test]
    fn references_are_a_set_of_locations() {
        let k = Kind::References;
        assert!(same_locations(k, &[1, 2, 3], &[3, 1, 2]));
        assert!(!same_locations(k, &[1, 2, 3], &[1, 2]));
        assert!(!same_locations(k, &[1, 2, 3], &[1, 2, 4]));
    }

    #[test]
    fn implementations_are_a_set_of_locations() {
        let k = Kind::Implementation;
        assert!(same_locations(k, &[1, 2, 3], &[3, 1, 2]));
        assert!(same_locations(k, &[1, 1, 2], &[2, 1, 1]));
        assert!(!same_locations(k, &[1, 2, 3], &[1, 2]));
        assert!(!same_locations(k, &[1, 2], &[1, 2, 3]));
        assert!(!same_locations(k, &[1, 2, 3], &[1, 2, 4]));
        assert!(!same_locations(k, &[1, 1, 2], &[1, 2, 2]));
        assert!(!same_locations(k, &[1, 1, 2], &[1, 2]));
    }

    #[test]
    fn only_a_child_that_does_not_pull_diagnostics_is_read_as_pushed() {
        // jdtls: another process, no `diagnosticProvider`.
        assert!(reads_what_was_pushed(true, false));
        // The Kotlin LSP: another process that answers the pull.
        assert!(!reads_what_was_pushed(true, true));
        // This crate's server, in the test's own process.
        assert!(!reads_what_was_pushed(false, true));
        assert!(!reads_what_was_pushed(false, false));
    }

    #[test]
    fn the_private_data_of_a_kotlin_diagnostic_is_the_only_thing_stripped() {
        let mut answer: Value = serde_json::from_str(
            r#"[{"code":"UNRESOLVED_REFERENCE","data":{"diagnosticClass":"X","psi":{"startOffset":1}},"message":"m","range":{},"severity":1,"source":"Kotlin"},
                {"code":"1","data":{"id":"jdtls"},"message":"m","range":{},"severity":1,"source":"Java"}]"#,
        )
        .unwrap();
        strip_kotlin_diagnostic_data(&mut answer);
        assert_eq!(
            answer,
            serde_json::from_str::<Value>(
                r#"[{"code":"UNRESOLVED_REFERENCE","message":"m","range":{},"severity":1,"source":"Kotlin"},
                    {"code":"1","data":{"id":"jdtls"},"message":"m","range":{},"severity":1,"source":"Java"}]"#
            )
            .unwrap()
        );
    }

    #[test]
    fn a_builtins_place_is_answered_by_the_stdlib_source_and_nothing_else_is() {
        let builtins = r#"[{"range":{"end":{"character":26,"line":60},"start":{"character":19,"line":60}},"uri":"<library>/util-8.jar/kotlin/kotlin.kotlin_builtins"}]"#;
        let source = r#"[{"range":{"end":{"character":27,"line":18},"start":{"character":20,"line":18}},"uri":"<library>/kotlin-stdlib-2.4.21.jar/jvmMain/kotlin/Boolean.kt"}]"#;
        let elsewhere = r#"[{"range":{"end":{"character":27,"line":18},"start":{"character":20,"line":18}},"uri":"file:///com/demo/Boolean.kt"}]"#;
        assert!(builtins_answered_by_their_source(builtins, source));
        assert!(!builtins_answered_by_their_source(builtins, elsewhere));
        assert!(!builtins_answered_by_their_source(builtins, "[]"));
        // Two stdlib sources are not a builtins place: their ranges count.
        assert!(!builtins_answered_by_their_source(
            source,
            source.replace("18", "19").as_str()
        ));
        assert!(!builtins_answered_by_their_source(source, source));
    }

    #[test]
    fn other_locations_keep_their_order() {
        assert!(same_locations(Kind::Definition, &[1, 2, 3], &[1, 2, 3]));
        assert!(!same_locations(Kind::Definition, &[1, 2, 3], &[3, 1, 2]));
    }

    #[test]
    fn a_type_hierarchy_ignores_only_data_and_empty_tags() {
        let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n");
        let jdtls = r#"{"items":[{"data":{"handle":"/jdk/x"},"kind":5,"name":"A","tags":[],"uri":"file:///A.java"}],"subtypes":[{"data":"h","kind":5,"name":"B","tags":[],"uri":"file:///B.java"}],"supertypes":[]}"#;
        let javak = r#"{"items":[{"kind":5,"name":"A","uri":"file:///A.java"}],"subtypes":[{"kind":5,"name":"B","uri":"file:///B.java"}],"supertypes":[]}"#;
        let diff = |kind: Kind, a: &str, b: &str| kind.difference_in(a, b, &fixture, false);
        assert!(diff(Kind::TypeHierarchy, jdtls, javak).is_none());
        assert!(diff(Kind::TypeHierarchy, javak, jdtls).is_none());
        assert!(diff(Kind::TypeHierarchy, jdtls, &javak.replace("\"A\"", "\"C\"")).is_some());
        assert!(
            diff(
                Kind::TypeHierarchy,
                jdtls,
                &javak.replace("B.java", "D.java")
            )
            .is_some()
        );
        assert!(
            diff(
                Kind::TypeHierarchy,
                jdtls,
                &javak.replace("\"name\":\"A\"", "\"name\":\"A\",\"tags\":[1]")
            )
            .is_some()
        );
        let mut answer: Value = serde_json::from_str(jdtls).unwrap();
        strip_hierarchy_private(&mut answer);
        assert_eq!(answer, serde_json::from_str::<Value>(javak).unwrap());
    }

    #[test]
    fn a_call_hierarchy_ignores_only_data_and_empty_tags() {
        let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n");
        let jdtls = r#"{"items":[{"data":{"h":1},"kind":6,"name":"a","tags":[],"uri":"file:///A.java"}],"incomingCalls":[{"from":{"data":"x","kind":6,"name":"b","tags":[],"uri":"file:///B.java"},"fromRanges":[1]}],"outgoingCalls":[{"to":{"data":"y","kind":6,"name":"c","tags":[],"uri":"file:///C.java"},"fromRanges":[2]}]}"#;
        let javak = r#"{"items":[{"data":[3,4],"kind":6,"name":"a","uri":"file:///A.java"}],"incomingCalls":[{"from":{"kind":6,"name":"b","uri":"file:///B.java"},"fromRanges":[1]}],"outgoingCalls":[{"to":{"data":[0,0],"kind":6,"name":"c","uri":"file:///C.java"},"fromRanges":[2]}]}"#;
        let diff = |a: &str, b: &str| Kind::CallHierarchy.difference_in(a, b, &fixture, false);
        assert!(diff(jdtls, javak).is_none());
        assert!(diff(javak, jdtls).is_none());
        assert!(diff(jdtls, &javak.replace("\"b\"", "\"z\"")).is_some());
        assert!(diff(jdtls, &javak.replace("C.java", "D.java")).is_some());
        assert!(
            diff(
                jdtls,
                &javak.replace("\"fromRanges\":[2]", "\"fromRanges\":[3]")
            )
            .is_some()
        );
        assert!(
            diff(
                jdtls,
                &javak.replace("\"name\":\"a\"", "\"name\":\"a\",\"tags\":[1]")
            )
            .is_some()
        );
    }
}
