use super::*;

/// A place a rename edit writes: the file, the chars the old name takes,
/// the text written and the chars kept at its start and its end.
type Place<'a> = (&'a Url, usize, &'a str, (usize, usize));

impl Backend {
    pub(super) async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        let at = params.text_document_position;
        let snapshot = self.indexer.snapshot();
        let Some(found) = snapshot.declaration_at(&at.text_document.uri, cursor(at.position))
        else {
            // jdtls answers a name that is nothing it can rename with an
            // empty edit.
            let from_jdtls = self
                .indexer
                .language(&at.text_document.uri)
                .is_some_and(|language| protocol(language).follows_jdtls());
            return Ok(from_jdtls.then(|| WorkspaceEdit {
                changes: Some(HashMap::new()),
                ..WorkspaceEdit::default()
            }));
        };
        // A library's declaration is not the workspace's to rename.
        if found.file.library {
            return Ok(None);
        }
        let follows_jdtls = protocol(found.file.language).follows_jdtls();
        // An override of a library's member is renamed alone (Kotlin spec,
        // Overriding: a new name overrides nothing, so `override` goes).
        let alone = protocol(found.file.language).renames_override_of_library_alone()
            && snapshot.overrides_only_outside_the_workspace(&found);
        let tied = if alone {
            vec![found.clone()]
        } else {
            snapshot.tied_to(&found)
        };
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
                let top_level_declarations = tied
                    .file
                    .tree
                    .children
                    .iter()
                    .filter(|top| !is_header_or_comment(top))
                    .count();
                crate::feature::semantic::is_type_declaration(tied.node)
                    && tied
                        .file
                        .tree
                        .children
                        .iter()
                        .any(|top| std::ptr::eq(top, tied.node))
                    && protocol(tied.file.language)
                        .moves_file_with_type(top_level_declarations == 1)
                    && file_stem(&tied.file.uri).is_some_and(|stem| stem == tied.name.text)
            })
            .map(|tied| tied.file.uri.clone());
        let mut changes: HashMap<Url, Vec<TextEdit>> = HashMap::new();
        // Where each name is written and what it becomes: a record's
        // accessor takes the name of a getter where its component is renamed.
        // The last value is the chars kept at the start and at the end of the
        // old name (see `kept_chars`).
        let mut places: std::collections::BTreeMap<(&str, Position), Place<'_>> =
            std::collections::BTreeMap::new();
        let smallest_edits = protocol(found.file.language).sends_smallest_rename_edits();
        let accessor_name;
        // Where Java calls a renamed Kotlin property's getter or setter:
        // each is written with its own prefix.
        let accessor_edits = snapshot.accessor_renames_of(&found, &params.new_name);
        let component = if follows_jdtls {
            match snapshot.component_rename(&found, &at.text_document.uri, cursor(at.position)) {
                Some(crate::feature::semantic::ComponentRename::Refused) => return Ok(None),
                Some(crate::feature::semantic::ComponentRename::DeclarationOnly) => true,
                None => false,
            }
        } else {
            false
        };
        if component {
            places.insert(
                (found.file.uri.as_str(), found.selection()),
                (
                    &found.file.uri,
                    found.name.text.chars().count(),
                    params.new_name.as_str(),
                    kept_chars(smallest_edits, &found.name.text, &params.new_name),
                ),
            );
        } else {
            let mut named: Vec<(crate::feature::semantic::Found<'_>, &str)> = Vec::new();
            if follows_jdtls
                && let Some((accessor, name)) = snapshot.renamed_accessor(&found, &params.new_name)
            {
                accessor_name = name;
                named.push((accessor, accessor_name.as_str()));
            }
            named.splice(
                0..0,
                tied.into_iter()
                    .map(|tied| (tied, params.new_name.as_str())),
            );
            for (tied, new_name) in named {
                let length = tied.name.text.chars().count();
                let uses = snapshot
                    .uses_of(&tied)
                    .into_iter()
                    .chain(snapshot.javadoc_uses_of(&tied));
                let kept = kept_chars(smallest_edits, &tied.name.text, new_name);
                for (uri, at) in uses {
                    places.insert((uri.as_str(), at), (uri, length, new_name, kept));
                }
            }
            // The text written in the file is not the old name: the whole
            // name is replaced.
            for (uri, at, length, written) in &accessor_edits {
                places.insert(
                    (uri.as_str(), *at),
                    (*uri, *length, written.as_str(), (0, 0)),
                );
            }
            // The `override` modifier goes with the name it overrode.
            if alone && let Some((at, length)) = override_modifier_place(&found) {
                places.insert(
                    (found.file.uri.as_str(), at),
                    (&found.file.uri, length, "", (0, 0)),
                );
            }
            for (uri, at) in snapshot.javadoc_tags_of(&found) {
                places.insert(
                    (uri.as_str(), at),
                    (
                        uri,
                        found.name.text.chars().count(),
                        params.new_name.as_str(),
                        kept_chars(smallest_edits, &found.name.text, &params.new_name),
                    ),
                );
            }
        }
        for ((_, at), (uri, length, new_name, (kept_start, kept_end))) in places {
            let start = Position {
                line: at.line,
                column: at.column + kept_start as u32,
            };
            let end = Position {
                line: at.line,
                column: at.column + (length - kept_end) as u32,
            };
            // The new name without the chars kept at its start and its end.
            let new_text: String = new_name
                .chars()
                .skip(kept_start)
                .take(new_name.chars().count() - kept_start - kept_end)
                .collect();
            changes.entry(uri.clone()).or_default().push(TextEdit {
                range: Range {
                    start: lsp_position(start),
                    end: lsp_position(end),
                },
                new_text,
            });
        }
        // jdtls writes the edits of a file as one: from where its first
        // edit starts to where its last ends, the text between kept.
        if follows_jdtls {
            for (uri, edits) in &mut changes {
                if edits.len() > 1
                    && let Some(file) = snapshot.file(uri)
                {
                    *edits = vec![merged_edit(file, edits)];
                }
            }
        }
        let mut uris: Vec<&Url> = changes.keys().collect();
        uris.sort();
        let moved = moved
            .filter(|_| self.renames_files.load(Ordering::Relaxed))
            .and_then(|old_uri| {
                let name = file_name(&old_uri)?;
                let (_, extension) = name.rsplit_once('.')?;
                let new_uri = old_uri
                    .join(&format!("{}.{extension}", params.new_name))
                    .ok()?;
                Some((old_uri, new_uri))
            });
        let by_document = self.edits_by_document.load(Ordering::Relaxed)
            && (follows_jdtls || protocol(found.file.language).renames_by_document_version());
        if moved.is_some() || by_document {
            // The edits of each file, then the move, as jdtls sends them,
            // with the empty `changes` it writes beside them.
            let versioned = protocol(found.file.language).renames_by_document_version();
            let mut operations: Vec<DocumentChangeOperation> = uris
                .into_iter()
                .map(|uri| {
                    DocumentChangeOperation::Edit(TextDocumentEdit {
                        text_document: OptionalVersionedTextDocumentIdentifier {
                            uri: uri.clone(),
                            version: if versioned {
                                self.indexer.version(uri)
                            } else {
                                None
                            },
                        },
                        edits: changes[uri].iter().cloned().map(OneOf::Left).collect(),
                    })
                })
                .collect();
            if let Some((old_uri, new_uri)) = moved {
                operations.push(DocumentChangeOperation::Op(ResourceOp::Rename(
                    RenameFile {
                        old_uri,
                        new_uri,
                        options: None,
                        annotation_id: None,
                    },
                )));
            }
            return Ok(Some(WorkspaceEdit {
                changes: follows_jdtls.then(HashMap::new),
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
        // A name the workspace never declares can still be the other
        // language's name for a declaration: `getRadius()` of a Kotlin
        // property `radius`.
        let is_the_workspaces = !name.in_package_or_import
            && (self.indexer.is_declared(&name.text)
                || self
                    .indexer
                    .snapshot()
                    .declaration_at(&uri, at)
                    .is_some_and(|found| !found.file.library));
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
        let range = Range {
            start: lsp_position(name.start),
            end: lsp_position(name.end),
        };
        // The Kotlin LSP answers the name with the range; jdtls answers the
        // bare range.
        if protocol(language).follows_jdtls() {
            return Ok(Some(PrepareRenameResponse::Range(range)));
        }
        Ok(Some(PrepareRenameResponse::RangeWithPlaceholder {
            range,
            placeholder: name.text,
        }))
    }
}

/// The last segment of a file's URI.
fn file_name(uri: &Url) -> Option<String> {
    uri.path_segments()?.next_back().map(str::to_owned)
}

/// The file's name without its extension.
fn file_stem(uri: &Url) -> Option<String> {
    file_name(uri)?
        .rsplit_once('.')
        .map(|(stem, _)| stem.to_owned())
}

/// A package line, an import or a comment: written at the top of a file
/// without declaring anything.
fn is_header_or_comment(node: &crate::parser::Syn) -> bool {
    matches!(
        node.kind.as_str(),
        "package_declaration" | "import_declaration" | "line_comment" | "block_comment"
    )
}

/// Where the `override` modifier of a method is written, and how many chars
/// it takes with the spaces or tabs after it (`override ` is 9).
fn override_modifier_place(
    found: &crate::feature::semantic::Found<'_>,
) -> Option<(crate::parser::Position, usize)> {
    let modifiers = found.node.first("modifiers")?;
    let text = modifiers.text.as_str();
    let word = "override";
    let offset = text.match_indices(word).map(|(at, _)| at).find(|&at| {
        let before = text[..at].chars().next_back();
        let after = text[at + word.len()..].chars().next();
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        !before.is_some_and(is_word) && !after.is_some_and(is_word)
    })?;
    let at_end = offset + word.len();
    let start = position_after(modifiers.start, &text[..offset]);
    let end = position_after(modifiers.start, &text[..at_end]);
    let after = found.file.text_between(end, found.node.end);
    let spaces = after
        .chars()
        .take_while(|c| *c == ' ' || *c == '\t')
        .count();
    Some((start, word.len() + spaces))
}

/// The position after `text`, written from `from`, with UTF-16 columns.
fn position_after(from: crate::parser::Position, text: &str) -> crate::parser::Position {
    text.chars().fold(from, |at, c| {
        if c == '\n' {
            crate::parser::Position {
                line: at.line + 1,
                column: 0,
            }
        } else {
            crate::parser::Position {
                line: at.line,
                column: at.column + c.len_utf16() as u32,
            }
        }
    })
}

/// The chars of an old name that a rename edit leaves out: the common prefix
/// of the old and the new name, then the common suffix of what is left of
/// both. Nothing is left out when the names are equal or `smallest` is false.
fn kept_chars(smallest: bool, old: &str, new: &str) -> (usize, usize) {
    if !smallest || old == new {
        return (0, 0);
    }
    let old: Vec<char> = old.chars().collect();
    let new: Vec<char> = new.chars().collect();
    let start = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let (old, new) = (&old[start..], &new[start..]);
    let end = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start, end)
}

/// The edits of one file as the single edit jdtls answers: the new name
/// written in place of each old one between the first start and the last end.
fn merged_edit(file: &crate::feature::semantic::FileView, edits: &[TextEdit]) -> TextEdit {
    let place = |at: tower_lsp::lsp_types::Position| cursor(at);
    let (first, last) = (&edits[0], &edits[edits.len() - 1]);
    let mut text = String::new();
    let mut from = first.range.start;
    for edit in edits {
        text.push_str(&file.text_between(place(from), place(edit.range.start)));
        text.push_str(&edit.new_text);
        from = edit.range.end;
    }
    TextEdit {
        range: Range {
            start: first.range.start,
            end: last.range.end,
        },
        new_text: text,
    }
}

#[cfg(test)]
#[path = "rename_tests.rs"]
mod tests;
