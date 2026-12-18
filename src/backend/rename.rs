use super::*;

impl Backend {
    pub(super) async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let at = params.text_document_position;
        let snapshot = self.indexer.snapshot();
        let Some(found) = snapshot.declaration_at(&at.text_document.uri, cursor(at.position))
        else {
            return Ok(None);
        };
        // A library's declaration is not the workspace's to rename.
        if found.file.library {
            return Ok(None);
        }
        let tied = snapshot.tied_to(&found);
        // A method overriding a library's cannot be renamed alone, and the
        // library's is not the workspace's to rename: jdtls refuses.
        if protocol(found.file.language).follows_jdtls()
            && (tied.iter().any(|tied| tied.file.library)
                || tied.iter().any(|tied| snapshot.overrides_object(tied)))
        {
            return Ok(None);
        }
        // A top-level type its file is named after moves the file with it.
        let moved = tied
            .iter()
            .find(|tied| {
                protocol(tied.file.language).follows_jdtls()
                    && crate::feature::semantic::is_type_declaration(tied.node)
                    && tied
                        .file
                        .tree
                        .children
                        .iter()
                        .any(|top| std::ptr::eq(top, tied.node))
                    && tied
                        .file
                        .uri
                        .path_segments()
                        .and_then(|mut segments| segments.next_back())
                        .is_some_and(|file_name| file_name == format!("{}.java", tied.name.text))
            })
            .map(|tied| tied.file.uri.clone());
        let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
        let mut places: Vec<(&Url, Position)> = Vec::new();
        for tied in tied {
            places.extend(snapshot.uses_of(&tied));
            places.extend(snapshot.javadoc_uses_of(&tied));
        }
        places.extend(snapshot.javadoc_tags_of(&found));
        places.sort_by(|left, right| (left.0.as_str(), left.1).cmp(&(right.0.as_str(), right.1)));
        places.dedup();
        for (uri, at) in places {
            let end = Position {
                line: at.line,
                column: at.column + found.name.text.chars().count() as u32,
            };
            changes.entry(uri.clone()).or_default().push(TextEdit {
                range: Range {
                    start: lsp_position(at),
                    end: lsp_position(end),
                },
                new_text: params.new_name.clone(),
            });
        }
        if let Some(old_uri) = moved.filter(|_| self.renames_files.load(Ordering::Relaxed))
            && let Ok(new_uri) = old_uri.join(&format!("{}.java", params.new_name))
        {
            // The edits, then the move, as jdtls sends them.
            let mut uris: Vec<&Url> = changes.keys().collect();
            uris.sort();
            let mut operations: Vec<DocumentChangeOperation> = uris
                .into_iter()
                .map(|uri| {
                    DocumentChangeOperation::Edit(TextDocumentEdit {
                        text_document: OptionalVersionedTextDocumentIdentifier {
                            uri: uri.clone(),
                            version: None,
                        },
                        edits: changes[uri].iter().cloned().map(OneOf::Left).collect(),
                    })
                })
                .collect();
            operations.push(DocumentChangeOperation::Op(ResourceOp::Rename(
                RenameFile {
                    old_uri,
                    new_uri,
                    options: None,
                    annotation_id: None,
                },
            )));
            return Ok(Some(WorkspaceEdit {
                document_changes: Some(DocumentChanges::Operations(operations)),
                ..WorkspaceEdit::default()
            }));
        }
        Ok(Some(WorkspaceEdit {
            changes: Some(changes),
            ..WorkspaceEdit::default()
        }))
    }

    pub(super) async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        let uri = params.text_document.uri;
        let Some(text) = self.indexer.text(&uri) else {
            return Ok(None);
        };
        let language = self.indexer.language(&uri).unwrap_or(FALLBACK_LANGUAGE);
        let at = Position {
            line: params.position.line,
            column: params.position.character,
        };
        let Some(name) = self.indexer.syntax(language).name_at(&text, at) else {
            return Ok(None);
        };
        let is_the_workspaces = !name.in_package_or_import && self.indexer.is_declared(&name.text);
        if !is_the_workspaces {
            return Ok(None);
        }
        // A name the workspace declares can still mean a library's
        // declaration here (`super.read(…)`), which jdtls does not rename.
        // (One overriding a library's method is refused by the rename.)
        if protocol(language).follows_jdtls() {
            let snapshot = self.indexer.snapshot();
            let found = snapshot.declaration_at(&uri, at);
            if found.as_ref().is_some_and(|found| found.file.library) {
                return Ok(None);
            }
            // A record component read where it is not declared (the call
            // of its implicit accessor, the parameter of a compact
            // constructor) is refused as well.
            if found.as_ref().is_some_and(|found| {
                snapshot.is_record_component(found)
                    && !(found.file.uri == uri && found.name.covers(at))
            }) {
                return Ok(None);
            }
        }
        Ok(Some(PrepareRenameResponse::Range(Range {
            start: lsp_position(name.start),
            end: lsp_position(name.end),
        })))
    }
}
