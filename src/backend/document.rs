use super::*;

impl Backend {
    /// As jdtls's references code lens: one at the name of each type and
    /// of each method or constructor a type declares, counted on resolve.
    pub(super) async fn code_lens(&self, params: CodeLensParams) -> Result<Option<Vec<CodeLens>>> {
        let uri = params.text_document.uri;
        if !self.follows_jdtls(&uri) {
            return Ok(None);
        }
        let snapshot = self.indexer.snapshot();
        let Some(file) = snapshot.file(&uri) else {
            return Ok(None);
        };
        let mut names = Vec::new();
        lens_names(&file.tree, &mut names);
        let lenses = names
            .into_iter()
            .map(|name| CodeLens {
                range: span_range((name.start, name.end)),
                command: None,
                data: Some(serde_json::json!([
                    uri,
                    lsp_position(name.start),
                    "references"
                ])),
            })
            .collect();
        Ok(Some(lenses))
    }

    pub(super) async fn code_lens_resolve(&self, lens: CodeLens) -> Result<CodeLens> {
        let Some(uri) = lens
            .data
            .as_ref()
            .and_then(|data| data.get(0))
            .and_then(Value::as_str)
            .and_then(|uri| Url::parse(uri).ok())
        else {
            return Ok(lens);
        };
        let position = lens.range.start;
        let places = self
            .references(ReferenceParams {
                text_document_position: TextDocumentPositionParams {
                    text_document: TextDocumentIdentifier { uri: uri.clone() },
                    position,
                },
                work_done_progress_params: WorkDoneProgressParams::default(),
                partial_result_params: PartialResultParams::default(),
                context: ReferenceContext {
                    include_declaration: false,
                },
            })
            .await?
            .unwrap_or_default();
        let title = if places.len() == 1 {
            "1 reference".to_owned()
        } else {
            format!("{} references", places.len())
        };
        Ok(CodeLens {
            command: Some(Command {
                title,
                command: "java.show.references".to_owned(),
                arguments: Some(vec![
                    serde_json::json!(uri),
                    serde_json::json!(position),
                    serde_json::json!(places),
                ]),
            }),
            ..lens
        })
    }

    pub(super) async fn code_action(
        &self,
        params: CodeActionParams,
    ) -> Result<Option<CodeActionResponse>> {
        let uri = params.text_document.uri;
        if !self.follows_jdtls(&uri) {
            return Ok(None);
        }
        let snapshot = self.indexer.snapshot();
        let Some(file) = snapshot.file(&uri) else {
            return Ok(None);
        };
        let actions = crate::feature::code_action::actions(
            &snapshot,
            file,
            cursor(params.range.start),
            cursor(params.range.end),
        );
        // What jdtls's client command is asked about: the request itself.
        let asked = serde_json::json!({
            "context": { "diagnostics": [] },
            "range": params.range,
            "textDocument": { "uri": uri },
        });
        Ok(Some(
            actions
                .into_iter()
                .map(|action| {
                    use crate::feature::code_action::Form;
                    let form = action.form;
                    let mut per_file: Vec<(Url, Vec<TextEdit>)> = action
                        .edits
                        .into_iter()
                        .map(|(uri, edits)| {
                            let edits = edits
                                .into_iter()
                                .map(|edit| TextEdit {
                                    range: Range {
                                        start: lsp_position(edit.start),
                                        end: lsp_position(edit.end),
                                    },
                                    new_text: edit.text,
                                })
                                .collect();
                            (uri, edits)
                        })
                        .collect();
                    let title = action.title;
                    let edit = match form {
                        Form::Changes => WorkspaceEdit {
                            changes: Some(per_file.into_iter().collect()),
                            ..WorkspaceEdit::default()
                        },
                        Form::Document | Form::DocumentBare => WorkspaceEdit {
                            changes: Some(Default::default()),
                            document_changes: Some(DocumentChanges::Edits(
                                per_file
                                    .drain(..)
                                    .map(|(uri, edits)| TextDocumentEdit {
                                        text_document: OptionalVersionedTextDocumentIdentifier {
                                            uri,
                                            version: None,
                                        },
                                        edits: edits.into_iter().map(OneOf::Left).collect(),
                                    })
                                    .collect(),
                            )),
                            ..WorkspaceEdit::default()
                        },
                    };
                    CodeActionOrCommand::CodeAction(CodeAction {
                        title: title.clone(),
                        kind: Some(CodeActionKind::from(action.kind.to_owned())),
                        // jdtls sends the field empty, whatever the request
                        // carried; some of its actions leave it out.
                        diagnostics: (form != Form::DocumentBare).then(Vec::new),
                        edit: action.asks.is_none().then_some(edit),
                        // What asks its user first is jdtls's client command.
                        command: action.asks.map(|refactoring| Command {
                            title: title.clone(),
                            command: "java.action.applyRefactoringCommand".to_owned(),
                            arguments: Some(vec![
                                serde_json::Value::String(refactoring.to_owned()),
                                asked.clone(),
                            ]),
                        }),
                        ..CodeAction::default()
                    })
                })
                .collect(),
        ))
    }

    pub(super) async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        let uri = params.text_document.uri;
        if !self.follows_jdtls(&uri) {
            return Ok(None);
        }
        let snapshot = self.indexer.snapshot();
        let Some(file) = snapshot.file(&uri) else {
            return Ok(None);
        };
        let mut data = Vec::new();
        let (mut line, mut column) = (0, 0);
        for token in snapshot.semantic_tokens(file) {
            let delta_line = token.at.line - line;
            let delta_start = if delta_line == 0 {
                token.at.column - column
            } else {
                token.at.column
            };
            data.push(SemanticToken {
                delta_line,
                delta_start,
                length: token.length,
                token_type: token.kind,
                token_modifiers_bitset: token.modifiers,
            });
            (line, column) = (token.at.line, token.at.column);
        }
        Ok(Some(SemanticTokensResult::Tokens(SemanticTokens {
            result_id: None,
            data,
        })))
    }

    pub(super) async fn inlay_hint(
        &self,
        params: InlayHintParams,
    ) -> Result<Option<Vec<InlayHint>>> {
        let uri = params.text_document.uri;
        if !self.follows_jdtls(&uri) {
            return Ok(None);
        }
        let snapshot = self.indexer.snapshot();
        let Some(file) = snapshot.file(&uri) else {
            return Ok(None);
        };
        let hints = crate::feature::inlay::hints(
            &snapshot,
            file,
            cursor(params.range.start),
            cursor(params.range.end),
        )
        .into_iter()
        .map(|hint| InlayHint {
            position: lsp_position(hint.at),
            label: InlayHintLabel::String(hint.label),
            kind: None,
            text_edits: None,
            tooltip: None,
            padding_left: None,
            padding_right: Some(true),
            data: None,
        })
        .collect();
        Ok(Some(hints))
    }

    pub(super) async fn selection_range(
        &self,
        params: SelectionRangeParams,
    ) -> Result<Option<Vec<SelectionRange>>> {
        let uri = params.text_document.uri;
        if !self.follows_jdtls(&uri) {
            return Ok(None);
        }
        let snapshot = self.indexer.snapshot();
        let Some(file) = snapshot.file(&uri) else {
            return Ok(None);
        };
        let answers = params
            .positions
            .into_iter()
            .filter_map(|position| {
                let spans =
                    crate::feature::selection::ranges(&file.tree, &file.text, cursor(position));
                spans.into_iter().rev().fold(None, |parent, (start, end)| {
                    Some(SelectionRange {
                        range: Range {
                            start: lsp_position(start),
                            end: lsp_position(end),
                        },
                        parent: parent.map(Box::new),
                    })
                })
            })
            .collect();
        Ok(Some(answers))
    }

    pub(super) async fn formatting(
        &self,
        params: DocumentFormattingParams,
    ) -> Result<Option<Vec<TextEdit>>> {
        Ok(self.formatted(&params.text_document.uri, &params.options, None))
    }

    pub(super) async fn range_formatting(
        &self,
        params: DocumentRangeFormattingParams,
    ) -> Result<Option<Vec<TextEdit>>> {
        let range = (cursor(params.range.start), cursor(params.range.end));
        Ok(self.formatted(&params.text_document.uri, &params.options, Some(range)))
    }
}
