use super::*;

/// `text` with the space after each comma inside `<…>` dropped.
pub(super) fn tight_type_arguments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ',' if depth > 0 => {
                out.push(',');
                while characters.peek() == Some(&' ') {
                    characters.next();
                }
                continue;
            }
            _ => {}
        }
        out.push(character);
    }
    out
}

/// An empty range at a declaration's name: what a client is sent to.
/// A Java proposal as the item jdtls sends: the label with its parameters
/// beside it and the type or package as their description, the kind, what
/// it inserts (a snippet where it writes arguments), its detail and
/// documentation, and the import it adds.
///
/// With `listed`, the ranges a list replaces by default, the item is
/// written as jdtls writes it for a client that reads list defaults
/// ([`completion_list`]): its edit always an insert-and-replace edit, and
/// its filter and insert texts as jdtls fills them for its kind.
pub(super) fn java_completion_item(
    proposal: crate::feature::completion::Proposal,
    imports_at: (tower_lsp::lsp_types::Position, bool),
    cursor_at: tower_lsp::lsp_types::Position,
    listed: Option<(Range, Range)>,
    word_start: tower_lsp::lsp_types::Position,
) -> CompletionItem {
    use crate::feature::completion::ItemKind;
    let mut proposal = proposal;
    // JDT prints a declaration's types from their signatures, its type
    // arguments with no space after the comma (`Map<String,String>`).
    if !matches!(
        proposal.shown.kind,
        Some(ItemKind::Snippet | ItemKind::Keyword | ItemKind::Text)
    ) {
        let texts = [
            &mut proposal.label_detail,
            &mut proposal.shown.description,
            &mut proposal.shown.detail,
        ];
        for text in texts.into_iter().flatten() {
            if text.contains(", ") && text.contains('<') {
                *text = tight_type_arguments(text);
            }
        }
    }
    let mut shown = proposal.shown;
    let item_kind = shown.kind.unwrap_or_default();
    let kind = match item_kind {
        ItemKind::Text => CompletionItemKind::TEXT,
        ItemKind::Method => CompletionItemKind::METHOD,
        ItemKind::Constructor => CompletionItemKind::CONSTRUCTOR,
        ItemKind::Field => CompletionItemKind::FIELD,
        ItemKind::Constant => CompletionItemKind::CONSTANT,
        ItemKind::EnumMember => CompletionItemKind::ENUM_MEMBER,
        ItemKind::Variable => CompletionItemKind::VARIABLE,
        ItemKind::Class => CompletionItemKind::CLASS,
        ItemKind::Interface => CompletionItemKind::INTERFACE,
        ItemKind::Enum => CompletionItemKind::ENUM,
        ItemKind::Struct => CompletionItemKind::STRUCT,
        ItemKind::Module => CompletionItemKind::MODULE,
        ItemKind::Keyword => CompletionItemKind::KEYWORD,
        ItemKind::Snippet => CompletionItemKind::SNIPPET,
    };
    let label = shown.label.unwrap_or(proposal.label);
    let label_details = (proposal.label_detail.is_some() || shown.description.is_some()).then_some(
        CompletionItemLabelDetails {
            detail: proposal.label_detail.clone(),
            description: shown.description.clone(),
        },
    );
    let receiver_edit = shown
        .receiver_edit
        .take()
        .map(|(start, end, new_text)| TextEdit {
            range: Range {
                start: lsp_position(start),
                end: lsp_position(end),
            },
            new_text,
        });
    let additional_text_edits = shown.import.take().map(|import| {
        let (at, after_a_line) = imports_at;
        let new_text = if after_a_line {
            format!("\n{}", import.trim_end())
        } else {
            import
        };
        let edit = TextEdit {
            range: Range { start: at, end: at },
            new_text,
        };
        let mut edits: Vec<TextEdit> = receiver_edit.into_iter().collect();
        if shown.import_twice {
            edits.extend([edit.clone(), edit]);
        } else {
            edits.push(edit);
        }
        edits
    });
    let inserted = shown.insert.unwrap_or(proposal.name.clone());
    // What a qualified name being written is replaced with, whole.
    let replaces = shown
        .replaces
        .or(shown.replaces_to.map(|_| crate::parser::Position {
            line: cursor_at.line,
            column: cursor_at.character,
        }));
    // The call statement `x().a|(node);` jdtls rewrites whole: its edit
    // replaces the name, parentheses and `;` too, and inserts at the name.
    let call_ends = shown.call_ends.map(lsp_position);
    let Some((insert, replace)) = listed else {
        let text_edit = replaces
            .map(|from| {
                CompletionTextEdit::Edit(TextEdit {
                    range: Range {
                        start: lsp_position(from),
                        end: shown.replaces_to.map_or(cursor_at, lsp_position),
                    },
                    new_text: inserted.clone(),
                })
            })
            .or_else(|| {
                call_ends.map(|to| {
                    CompletionTextEdit::Edit(TextEdit {
                        range: Range {
                            start: word_start,
                            end: to,
                        },
                        new_text: inserted.clone(),
                    })
                })
            });
        return CompletionItem {
            filter_text: Some(proposal.name.clone()),
            insert_text: Some(inserted),
            text_edit,
            insert_text_format: shown.snippet.then_some(InsertTextFormat::SNIPPET),
            label,
            label_details,
            kind: Some(kind),
            detail: shown.detail,
            documentation: shown.documentation.map(|text| {
                Documentation::MarkupContent(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: text,
                })
            }),
            deprecated: shown.deprecated.then_some(true),
            tags: shown
                .deprecated
                .then(|| vec![CompletionItemTag::DEPRECATED]),
            sort_text: Some(proposal.sort),
            additional_text_edits,
            ..CompletionItem::default()
        };
    };
    let replace = Range {
        end: call_ends.map_or(replace.end, |to| replace.end.max(to)),
        ..replace
    };
    // An item replacing more than the name typed replaces it all, either way.
    let (insert, replace) = match replaces {
        Some(from) => {
            let from = lsp_position(from);
            let to = shown.replaces_to.map_or(cursor_at, lsp_position);
            (
                Range {
                    start: from,
                    end: if shown.inserts_to_cursor {
                        insert.end
                    } else {
                        insert.end.max(to)
                    },
                },
                Range {
                    start: from,
                    end: replace.end.max(to),
                },
            )
        }
        None => (insert, replace),
    };
    // What jdtls filters an item by, and the text it says it inserts: the
    // name of what is named, the whole text of what is only written.
    let (filter_text, insert_text) = match item_kind {
        ItemKind::Keyword | ItemKind::Module => (Some(inserted.clone()), None),
        ItemKind::Snippet if shown.listed_whole => (Some(label.clone()), Some(inserted.clone())),
        ItemKind::Snippet => (None, None),
        ItemKind::Method => {
            let mut filter = format!(
                "{}{}",
                proposal.name,
                proposal.label_detail.as_deref().unwrap_or_default()
            );
            if let Some(returns) = &shown.description {
                filter.push_str(" : ");
                filter.push_str(returns);
            }
            (Some(filter), Some(proposal.name.clone()))
        }
        ItemKind::Constructor => (
            Some(format!(
                "{inserted}{}",
                proposal.label_detail.as_deref().unwrap_or_default()
            )),
            Some(proposal.name.clone()),
        ),
        _ => (Some(label.clone()), Some(proposal.name.clone())),
    };
    let documentation = shown.documentation.map(|text| {
        Documentation::MarkupContent(MarkupContent {
            kind: MarkupKind::Markdown,
            value: text,
        })
    });
    CompletionItem {
        filter_text,
        insert_text,
        text_edit: Some(CompletionTextEdit::InsertAndReplace(InsertReplaceEdit {
            new_text: inserted,
            insert,
            replace,
        })),
        insert_text_format: Some(if shown.snippet {
            InsertTextFormat::SNIPPET
        } else {
            InsertTextFormat::PLAIN_TEXT
        }),
        label,
        label_details,
        kind: Some(kind),
        detail: shown.detail,
        // Sent with the list where jdtls sends it there; otherwise on
        // resolve ([`completion_list::Lists::defer`]).
        documentation,
        tags: shown
            .deprecated
            .then(|| vec![CompletionItemTag::DEPRECATED]),
        sort_text: Some(proposal.sort),
        additional_text_edits,
        ..CompletionItem::default()
    }
}

/// Where an import goes in `file`: after its last import, else after its
/// package declaration (the edit then starts a line of its own), else at
/// its start.
pub(super) fn import_position(
    file: &crate::feature::semantic::FileView,
) -> (tower_lsp::lsp_types::Position, bool) {
    let children = &file.tree.children;
    let last = children
        .iter()
        .rev()
        .find(|child| child.kind == "import_declaration")
        .or_else(|| {
            children
                .iter()
                .find(|child| child.kind == "package_declaration")
        });
    match last {
        Some(declaration) => (lsp_position(declaration.end), true),
        None => (
            tower_lsp::lsp_types::Position {
                line: 0,
                character: 0,
            },
            false,
        ),
    }
}

/// The ranges a Java list replaces by default, as jdtls says them: the
/// name typed up to the cursor, and, where the client replaces, the whole
/// name the cursor is in.
pub(super) fn default_ranges(text: &str, cursor: tower_lsp::lsp_types::Position) -> (Range, Range) {
    let line = text.lines().nth(cursor.line as usize).unwrap_or_default();
    let units: Vec<u16> = line.encode_utf16().collect();
    let at = (cursor.character as usize).min(units.len());
    let is_name = |unit: u16| {
        char::from_u32(u32::from(unit)).is_some_and(|character| {
            character.is_alphanumeric() || character == '_' || character == '$'
        })
    };
    let start = at
        - units[..at]
            .iter()
            .rev()
            .take_while(|unit| is_name(**unit))
            .count();
    let end = at
        + units[at..]
            .iter()
            .take_while(|unit| is_name(**unit))
            .count();
    let position = |character: usize| tower_lsp::lsp_types::Position {
        line: cursor.line,
        character: character as u32,
    };
    (
        Range {
            start: position(start),
            end: position(at),
        },
        Range {
            start: position(start),
            end: position(end),
        },
    )
}

impl Backend {
    pub(super) async fn completion_resolve(
        &self,
        mut item: CompletionItem,
    ) -> Result<CompletionItem> {
        // An item of the Kotlin list is documented once it is asked for.
        if let Some(declaration) = item
            .data
            .as_ref()
            .and_then(|data| data.get("declaration"))
            .filter(|declaration| declaration.is_object())
        {
            let uri = declaration["uri"]
                .as_str()
                .and_then(|uri| Url::parse(uri).ok());
            let at = crate::parser::Position {
                line: declaration["line"].as_u64().unwrap_or_default() as u32,
                column: declaration["character"].as_u64().unwrap_or_default() as u32,
            };
            if let Some(uri) = uri
                && let Some(text) = crate::feature::kotlin::completion::documentation(
                    &self.indexer.snapshot(),
                    &uri,
                    at,
                )
            {
                item.documentation = Some(Documentation::MarkupContent(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: text,
                }));
            }
            return Ok(item);
        }
        Ok(self.completion_lists.resolve(item))
    }

    pub(super) async fn completion(
        &self,
        params: CompletionParams,
    ) -> Result<Option<CompletionResponse>> {
        let at = params.text_document_position;
        let snapshot = self
            .indexer
            .snapshot_for(&at.text_document.uri)
            .in_project(self.indexer.link_project_of(&at.text_document.uri));
        let Some(file) = snapshot.file(&at.text_document.uri) else {
            return Ok(None);
        };
        let implied = self.indexer.implied_package(&at.text_document.uri);
        if protocol(file.language).follows_jdtls() {
            // As jdtls offers them: an item per overload, ranked, at most
            // fifty, the list then incomplete; each as jdtls shows it.
            let (proposals, incomplete) = crate::feature::completion::items(
                &snapshot,
                file,
                cursor(at.position),
                implied.as_deref(),
            );
            let imports_at = import_position(file);
            let listed = self
                .completion_defaults
                .load(Ordering::Relaxed)
                .then(|| default_ranges(&file.text, at.position));
            let word_start = default_ranges(&file.text, at.position).0.start;
            let eager: Vec<bool> = proposals
                .iter()
                .map(|proposal| proposal.shown.listed_whole)
                .collect();
            let mut items: Vec<CompletionItem> = proposals
                .into_iter()
                .map(|proposal| {
                    java_completion_item(proposal, imports_at, at.position, listed, word_start)
                })
                .collect();
            if let Some((insert, replace)) = listed {
                self.completion_lists
                    .defer(&mut items, &eager, insert, replace);
            }
            return Ok(Some(CompletionResponse::List(CompletionList {
                is_incomplete: incomplete,
                items,
            })));
        }
        let at_cursor = cursor(at.position);
        if let Some(items) =
            crate::feature::kotlin::imports::items(&snapshot, file, at_cursor)
                .or_else(|| {
                    crate::feature::kotlin::completion::member_items(&snapshot, file, at_cursor)
                })
                .or_else(|| crate::feature::kotlin::scope::items(&snapshot, file, at_cursor))
        {
            if let Ok(mut applies) = self.kotlin_applies.lock() {
                *applies = Some((
                    at.text_document.uri.clone(),
                    at.position,
                    items
                        .iter()
                        .map(crate::feature::kotlin::completion::insert_text)
                        .collect(),
                ));
            }
            return Ok(Some(CompletionResponse::List(CompletionList {
                is_incomplete: true,
                items: kotlin_completion_items(items, at.position),
            })));
        }
        let offers = crate::feature::completion::offers(
            &snapshot,
            file,
            cursor(at.position),
            implied.as_deref(),
        );
        Ok(Some(CompletionResponse::Array(
            offers
                .into_iter()
                .map(|offer| {
                    use crate::feature::completion::OfferKind;
                    // As the Kotlin LSP files them: a member that holds a
                    // value is a property.
                    let kind = match offer.kind {
                        OfferKind::Field => CompletionItemKind::PROPERTY,
                        OfferKind::Keyword => CompletionItemKind::KEYWORD,
                        OfferKind::Local => CompletionItemKind::VARIABLE,
                        OfferKind::Method => CompletionItemKind::METHOD,
                        OfferKind::Package => CompletionItemKind::MODULE,
                        OfferKind::Type => CompletionItemKind::CLASS,
                    };
                    CompletionItem {
                        label: offer.name,
                        kind: Some(kind),
                        sort_text: Some(offer.rank),
                        ..CompletionItem::default()
                    }
                })
                .collect(),
        )))
    }
}

/// The items of a list the Kotlin LSP answers after a `.`: each with its
/// details beside the label, an empty edit at the cursor, and the command
/// the client runs to have the server write what was chosen.
fn kotlin_completion_items(
    items: Vec<crate::feature::kotlin::completion::Item>,
    cursor: tower_lsp::lsp_types::Position,
) -> Vec<CompletionItem> {
    use crate::feature::kotlin::completion::Kind;
    use tower_lsp::lsp_types::{CompletionTextEdit, InsertReplaceEdit};
    let at = Range {
        start: cursor,
        end: cursor,
    };
    items
        .into_iter()
        .enumerate()
        .map(|(index, item)| CompletionItem {
            label: item.label,
            label_details: Some(CompletionItemLabelDetails {
                detail: (!item.detail.is_empty()).then_some(item.detail),
                description: (!item.description.is_empty()).then_some(item.description),
            }),
            kind: item.kind.map(|kind| match kind {
                Kind::Method => CompletionItemKind::METHOD,
                Kind::Function => CompletionItemKind::FUNCTION,
                Kind::Property => CompletionItemKind::PROPERTY,
                Kind::Variable => CompletionItemKind::VARIABLE,
                Kind::Constant => CompletionItemKind::CONSTANT,
                Kind::Operator => CompletionItemKind::OPERATOR,
                Kind::Struct => CompletionItemKind::STRUCT,
            }),
            sort_text: Some(format!("{index:010}")),
            text_edit: Some(CompletionTextEdit::InsertAndReplace(InsertReplaceEdit {
                new_text: String::new(),
                insert: at,
                replace: at,
            })),
            command: Some(tower_lsp::lsp_types::Command {
                title: "Apply Completion".to_owned(),
                command: KOTLIN_APPLY.to_owned(),
                arguments: Some(vec![serde_json::json!(index)]),
            }),
            data: Some(serde_json::json!({
                "KotlinCompletionItemKey": index,
                "configurationEntryId": "KotlinCompletionProvider",
                "declaration": item.declaration.map(|(uri, at)| serde_json::json!({
                    "uri": uri,
                    "line": at.line,
                    "character": at.column,
                })),
            })),
            ..CompletionItem::default()
        })
        .collect()
}

/// What the Kotlin LSP's command `jetbrains.kotlin.completion.apply` does:
/// writes the item chosen, at the cursor the list was asked at.
pub(super) const KOTLIN_APPLY: &str = "jetbrains.kotlin.completion.apply";

impl Backend {
    pub(super) async fn apply_kotlin_completion(&self, arguments: &[serde_json::Value]) {
        let Some(key) = arguments.first().and_then(serde_json::Value::as_u64) else {
            return;
        };
        let chosen = self.kotlin_applies.lock().ok().and_then(|applies| {
            let (uri, at, texts) = applies.as_ref()?;
            Some((uri.clone(), *at, texts.get(key as usize)?.clone()))
        });
        let Some((uri, at, text)) = chosen else {
            return;
        };
        let edit = TextEdit {
            range: Range { start: at, end: at },
            new_text: text,
        };
        let _ = self
            .client
            .apply_edit(WorkspaceEdit {
                changes: Some(std::collections::HashMap::from([(uri, vec![edit])])),
                ..WorkspaceEdit::default()
            })
            .await;
    }
}
