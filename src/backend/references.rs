use super::*;

pub(super) fn references_now(
    indexer: &Indexer,
    params: ReferenceParams,
) -> Result<Option<Vec<Location>>> {
    let at = params.text_document_position;
    let snapshot = indexer.snapshot_for_references(&at.text_document.uri);
    // An array's `length` is a field no type declares: jdtls answers
    // with the members that read one.
    if snapshot.array_length_at(&at.text_document.uri, cursor(at.position)) {
        let places = snapshot
            .array_length_readers()
            .into_iter()
            .map(|(uri, name)| Location {
                uri: uri.clone(),
                range: Range {
                    start: lsp_position(name.start),
                    end: lsp_position(name.end),
                },
            })
            .collect();
        return Ok(Some(places));
    }
    let Some(found) = snapshot.declaration_at(&at.text_document.uri, cursor(at.position)) else {
        return Ok(None);
    };
    let java = protocol(found.file.language).follows_jdtls();
    // jdtls searches the libraries' sources too: the JDK calls a method
    // of the JDK.
    let everywhere = |of: &Found<'_>| {
        let mut uses = snapshot.uses_of(of);
        if java {
            uses.extend(snapshot.library_uses_of(of));
        }
        uses
    };
    let mut uses = snapshot.uses_of(&found);
    let also = features(found.file.language).also_referenced(&snapshot, &found);
    // A KDoc link naming it (`[Name]`) is a use too.
    uses.extend(features(found.file.language).documentation_link_uses(&snapshot, &found));
    let overrides = features(found.file.language);
    let related = if found.node.kind == "method_declaration" {
        overrides.override_family(&snapshot, &found)
    } else {
        Vec::new()
    };
    // A call of a method it overrides or is overridden by may run it:
    // jdtls lists those calls too — but not `super.m()`, which runs the
    // one it names, unless the language lists those calls too.
    let super_calls = overrides.super_calls_of_overrides_are_references();
    // One search for the whole family: each file is read once, not once
    // per overrider. Each use says which overrider it means.
    let related_refs: Vec<&Found<'_>> = related.iter().collect();
    for (uri, at, index) in snapshot.uses_of_any(&related_refs) {
        let declared = (&related[index].file.uri, related[index].selection());
        if (uri, at) != declared && (super_calls || !is_super_call(&snapshot, uri, at)) {
            uses.push((uri, at));
        }
    }
    if java {
        let mut family: Vec<&Found<'_>> = vec![&found];
        family.extend(related.iter());
        for (uri, at, index) in snapshot.library_uses_of_any(&family) {
            let declared = (&family[index].file.uri, family[index].selection());
            if index == 0 || ((uri, at) != declared && !is_super_call(&snapshot, uri, at)) {
                uses.push((uri, at));
            }
        }
    }
    for also in also {
        // In Java their uses, not where they are declared.
        let declared = (&also.file.uri, also.selection());
        uses.extend(
            everywhere(&also)
                .into_iter()
                .filter(|(uri, at)| !java || (*uri, *at) != declared),
        );
    }
    if protocol(found.file.language).follows_jdtls() {
        // `this(in)` and `super(in)` call a constructor without naming it.
        if is_constructor(&found) {
            let calls = call_hierarchy::call_sites(&snapshot, &found);
            uses.extend(calls.into_iter().map(|(file, start, _)| (&file.uri, start)));
        }
        // jdtls's search leaves a javadoc's `{@link}` out of the
        // references; highlights and renames still reach it.
        uses = as_jdtls_reports(&snapshot, &found, uses);
    }
    // A Kotlin property is `getRadius()` to Java, a Java getter is
    // `radius` to Kotlin.
    uses.extend(snapshot.accessor_uses_of(&found));
    uses.sort_by(|left, right| (left.0.as_str(), left.1).cmp(&(right.0.as_str(), right.1)));
    uses.dedup();
    // The Kotlin LSP lists the declaration first, then the uses.
    if protocol(found.file.language).lists_declaration_first()
        && let Some(declared) = uses
            .iter()
            .position(|(uri, at)| **uri == found.file.uri && *at == found.selection())
    {
        uses[..=declared].rotate_right(1);
    }
    let name = found.name.text.as_str();
    let places = uses
        .into_iter()
        .map(|(uri, at)| {
            snapshot.extract_if_searched(uri);
            let end = match snapshot.file(uri) {
                Some(file) => {
                    let whole = java && protocol(file.language).follows_jdtls();
                    highlight::reference_end(file, at, name, whole)
                }
                None => Position {
                    line: at.line,
                    column: at.column + name.encode_utf16().count() as u32,
                },
            };
            Location {
                uri: uri.clone(),
                range: Range {
                    start: lsp_position(at),
                    end: lsp_position(end),
                },
            }
        })
        .collect();
    Ok(Some(places))
}

impl Backend {
    pub(super) async fn references(
        &self,
        params: ReferenceParams,
    ) -> Result<Option<Vec<Location>>> {
        // Searches the libraries: off the request loop, so that other
        // requests are answered meanwhile.
        let indexer = Arc::clone(&self.indexer);
        blocking(move || references_now(&indexer, params)).await
    }

    pub(super) async fn document_highlight(
        &self,
        params: DocumentHighlightParams,
    ) -> Result<Option<Vec<DocumentHighlight>>> {
        let at = params.text_document_position_params;
        let uri = at.text_document.uri;
        let snapshot = self.indexer.snapshot();
        let Some(file) = snapshot.file(&uri) else {
            return Ok(None);
        };
        if let Some(places) = highlight::special(&snapshot, file, cursor(at.position)) {
            return Ok(Some(places.into_iter().map(highlighted).collect()));
        }
        let found = highlight::var_at(&snapshot, file, cursor(at.position))
            .or_else(|| snapshot.declaration_at(&uri, cursor(at.position)));
        let Some(mut found) = found else {
            return Ok(None);
        };
        // The class `new Point(…)` names is the class, though the
        // constructor it calls is what a definition goes to.
        let is_constructor = matches!(
            found.node.kind.as_str(),
            "constructor_declaration" | "compact_constructor_declaration"
        );
        let at_the_declaration =
            found.name.covers(cursor(at.position)) || found.name.end == cursor(at.position);
        if is_constructor
            && !(found.file.uri == uri && at_the_declaration)
            && let Some(class) = snapshot.tied_to(&found).into_iter().nth(1)
        {
            found = class;
        }
        let names_a_type = matches!(
            found.node.kind.as_str(),
            "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration"
                | "annotation_type_declaration"
        );
        let mut uses = snapshot.uses_in(&found, Some(&uri));
        // A Kotlin property is `getRadius()` to Java, and a Java getter
        // is `radius` to Kotlin.
        uses.extend(
            snapshot
                .accessor_uses_of(&found)
                .into_iter()
                .filter(|(in_file, _)| **in_file == uri),
        );
        // `new Point(…)` names the class as much as the constructor it
        // calls.
        if names_a_type {
            for constructor in snapshot.tied_to(&found).into_iter().skip(1) {
                uses.extend(
                    snapshot
                        .uses_in(&constructor, Some(&uri))
                        .into_iter()
                        .filter(|(_, at)| *at != constructor.selection()),
                );
            }
        }
        let mut positions: Vec<Position> = uses.into_iter().map(|(_, at)| at).collect();
        if names_a_type {
            positions.extend(highlight::vars_of(&snapshot, file, &found));
        }
        let positions = highlight::of_a_component(file, found.name, cursor(at.position), positions);
        let mut places: Vec<highlight::Highlight> = positions
            .into_iter()
            .filter_map(|at| highlight::shown(file, at, names_a_type))
            .collect();
        // A javadoc naming it (`{@link #area()}`) is read there.
        let length = found.name.text.encode_utf16().count() as u32;
        places.extend(
            snapshot
                .javadoc_uses_of(&found)
                .into_iter()
                .filter(|(in_file, _)| **in_file == uri)
                .map(|(_, at)| highlight::Highlight {
                    start: at,
                    end: Position {
                        line: at.line,
                        column: at.column + length,
                    },
                    write: false,
                }),
        );
        let generated = highlight::generated(&snapshot, file, &found, names_a_type);
        let places = highlight::in_member_order(file, places, generated);
        Ok(Some(places.into_iter().map(highlighted).collect()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_lsp::lsp_types::{
        PartialResultParams, ReferenceContext, TextDocumentIdentifier, TextDocumentPositionParams,
        WorkDoneProgressParams,
    };

    /// The (line, character) of each reference of the method at `line`, `column`.
    fn references_at(source: &str, line: u32, column: u32) -> Vec<(u32, u32)> {
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/Core.kt").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
        let params = ReferenceParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position: tower_lsp::lsp_types::Position { line, character: column },
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
            context: ReferenceContext {
                include_declaration: true,
            },
        };
        references_now(&indexer, params)
            .expect("references")
            .unwrap_or_default()
            .iter()
            .map(|location| (location.range.start.line, location.range.start.character))
            .collect()
    }

    #[test]
    fn a_kotlin_method_lists_the_calls_of_its_overrides_and_their_super_calls() {
        // Core.m is overridden by Mid.m (which calls m() implicitly) and by
        // Leaf.m (which calls Mid's m with super<Mid>.m()). The override
        // declarations themselves are not listed.
        let source = "interface Core {\n\
                      \x20   fun m()\n\
                      }\n\
                      interface Mid : Core {\n\
                      \x20   override fun m() {}\n\
                      \x20   fun run() = m()\n\
                      }\n\
                      interface Leaf : Mid {\n\
                      \x20   override fun m() = super<Mid>.m()\n\
                      }\n";
        assert_eq!(
            references_at(source, 1, 8),
            vec![(1, 8), (5, 16), (8, 34)]
        );
    }
}
