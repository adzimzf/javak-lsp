use super::*;

/// References as jdtls lists them: a type named in an import is found at
/// the start of the import's qualified name (`org.jsoup.parser.Parser`),
/// a constructor called by `new Reader(in)` at its `new`, and the variable
/// of an enhanced `for` is not listed at its own declaration.
/// A type hierarchy item as jdtls makes one: the type's name and kind, at
/// the method shown where there is one; `null` for a type without the
/// method asked about. Its data says where the type (or method) and the
/// method first asked about are.
pub(super) fn type_item(
    indexer: &Indexer,
    snapshot: &Snapshot,
    item: &crate::feature::type_hierarchy::Item<'_>,
    target: Option<&Found<'_>>,
) -> TypeHierarchyItem {
    let shown = item.shown();
    let (name, detail) = crate::feature::type_hierarchy::name_and_detail(snapshot, &item.of);
    // The package is the folder's, as jdtls's package fragment is: a file no
    // source root holds is in the package its folders below the workspace
    // say.
    let detail = if item.of.file.library {
        detail
    } else {
        indexer.implied_package(&item.of.file.uri).unwrap_or(detail)
    };
    let kind = if item.without_method {
        SymbolKind::NULL
    } else {
        match item.of.node.kind.as_str() {
            "interface_declaration" | "annotation_type_declaration" => SymbolKind::INTERFACE,
            "enum_declaration" => SymbolKind::ENUM,
            _ => SymbolKind::CLASS,
        }
    };
    let place = |found: &Found<'_>| {
        serde_json::json!({
            "uri": found.file.uri,
            "line": found.selection().line,
            "character": found.selection().column,
        })
    };
    let target = target.or(item.method.as_ref());
    let name_end = Position {
        line: shown.name.start.line,
        column: shown.name.start.column
            + shown
                .name
                .text
                .split('<')
                .next()
                .unwrap_or_default()
                .trim()
                .encode_utf16()
                .count() as u32,
    };
    TypeHierarchyItem {
        name,
        kind,
        tags: None,
        detail: Some(detail),
        uri: shown.file.uri.clone(),
        range: span_range((
            crate::feature::type_hierarchy::range_start(shown),
            shown.node.end,
        )),
        selection_range: span_range((shown.name.start, name_end)),
        data: Some(serde_json::json!({
            "type": place(shown),
            "method": target.map(place),
        })),
    }
}

/// The names jdtls puts a code lens on: each type, nested ones too, and
/// each method, constructor or annotation element a type declares — not
/// what is declared inside a method.
/// The folder a file's packages start at: its own folder less the
/// folders its `package` names.
pub(super) fn package_root(
    snapshot: &crate::feature::semantic::Snapshot,
    file: &crate::feature::semantic::FileView,
) -> Option<std::path::PathBuf> {
    let mut folder = file.uri.to_file_path().ok()?.parent()?.to_path_buf();
    let package = crate::feature::semantic::package_of(snapshot, file).unwrap_or_default();
    for segment in package
        .split('.')
        .filter(|segment| !segment.is_empty())
        .rev()
    {
        if !folder.ends_with(segment) {
            return None;
        }
        folder.pop();
    }
    Some(folder)
}

/// A member as a call hierarchy item, selected at its name — or at
/// `shown_at`, a call it makes. `data` keeps where its name is, so the
/// item is found again whatever it is shown at.
pub(super) fn call_item(
    snapshot: &Snapshot,
    found: &Found<'_>,
    shown_at: Option<(Position, Position)>,
) -> CallHierarchyItem {
    // A generated member (Lombok's) is where its name stands for it.
    let name_end = if std::ptr::eq(found.name, found.node) {
        found.name.start
    } else {
        found.name.end
    };
    let selection = shown_at.unwrap_or((found.name.start, name_end));
    CallHierarchyItem {
        name: call_hierarchy::label(snapshot, found),
        kind: symbol_kind(call_hierarchy::kind_of(found).unwrap_or(Kind::Method)),
        tags: None,
        detail: call_hierarchy::detail(snapshot, found),
        uri: found.file.uri.clone(),
        range: span_range((found.node.start, found.node.end)),
        selection_range: span_range(selection),
        data: Some(serde_json::json!({
            "line": found.selection().line,
            "character": found.selection().column,
        })),
    }
}

/// The member a call hierarchy item stands for, found again where its
/// name is.
pub(super) fn item_of<'a>(snapshot: &'a Snapshot, item: &CallHierarchyItem) -> Option<Found<'a>> {
    let data = item.data.as_ref();
    let at = Position {
        line: data
            .and_then(|data| data["line"].as_u64())
            .map_or(item.selection_range.start.line, |line| line as u32),
        column: data
            .and_then(|data| data["character"].as_u64())
            .map_or(item.selection_range.start.character, |column| column as u32),
    };
    call_hierarchy::item_at(snapshot, &item.uri, at)
}

pub(super) fn incoming_calls_now(
    indexer: &Indexer,
    params: CallHierarchyIncomingCallsParams,
) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
    let snapshot = indexer.snapshot();
    let Some(of) = item_of(&snapshot, &params.item) else {
        return Ok(None);
    };
    let calls = call_hierarchy::incoming(&snapshot, &of)
        .into_iter()
        .map(|calls| CallHierarchyIncomingCall {
            // As jdtls does: the caller is shown at its first call.
            from: {
                snapshot.extract_if_searched(&calls.member.file.uri);
                call_item(&snapshot, &calls.member, calls.at.first().copied())
            },
            from_ranges: calls.at.iter().map(|&span| span_range(span)).collect(),
        })
        .collect();
    Ok(Some(calls))
}

pub(super) fn outgoing_calls_now(
    indexer: &Indexer,
    params: CallHierarchyOutgoingCallsParams,
) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
    let snapshot = indexer.snapshot();
    let Some(of) = item_of(&snapshot, &params.item) else {
        return Ok(None);
    };
    let calls = call_hierarchy::outgoing(&snapshot, &of)
        .into_iter()
        .map(|calls| CallHierarchyOutgoingCall {
            to: call_item(&snapshot, &calls.member, None),
            from_ranges: calls.at.iter().map(|&span| span_range(span)).collect(),
        })
        .collect();
    Ok(Some(calls))
}

/// Runs `work` on a thread of its own and waits for it without holding up
/// the request loop. One such search runs at a time, as the libraries'
/// files it reads stay in memory; one the client stopped waiting for
/// before its turn is not started.
pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<Option<T>> + Send + 'static,
) -> Result<Option<T>> {
    static ONE_AT_A_TIME: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    /// Marks the request given up when its future is dropped.
    struct GivenUp(Arc<AtomicBool>);
    impl Drop for GivenUp {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
        }
    }
    let given_up = Arc::new(AtomicBool::new(false));
    let _guard = GivenUp(Arc::clone(&given_up));
    let Ok(permit) = ONE_AT_A_TIME.acquire().await else {
        return Ok(None);
    };
    let answer = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        if given_up.load(Ordering::Relaxed) {
            return Ok(None);
        }
        work()
    })
    .await;
    answer.expect("a request's work panicked")
}

impl Backend {
    pub(super) async fn prepare_call_hierarchy(
        &self,
        params: CallHierarchyPrepareParams,
    ) -> Result<Option<Vec<CallHierarchyItem>>> {
        let at = params.text_document_position_params;
        let snapshot = self.indexer.snapshot();
        let Some(found) =
            call_hierarchy::item_at(&snapshot, &at.text_document.uri, cursor(at.position))
        else {
            return Ok(None);
        };
        Ok(Some(vec![call_item(&snapshot, &found, None)]))
    }

    pub(super) async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        // Searches the libraries: off the request loop, so that other
        // requests are answered meanwhile.
        let indexer = Arc::clone(&self.indexer);
        blocking(move || incoming_calls_now(&indexer, params)).await
    }

    pub(super) async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        // Searches the libraries: off the request loop, so that other
        // requests are answered meanwhile.
        let indexer = Arc::clone(&self.indexer);
        blocking(move || outgoing_calls_now(&indexer, params)).await
    }

    pub(super) async fn prepare_type_hierarchy(
        &self,
        params: TypeHierarchyPrepareParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        self.prepared_type_hierarchy(params)
    }

    pub(super) async fn supertypes(
        &self,
        params: TypeHierarchySupertypesParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        let indexer = Arc::clone(&self.indexer);
        blocking(move || Backend::type_hierarchy_related(&indexer, &params.item, true)).await
    }

    pub(super) async fn subtypes(
        &self,
        params: TypeHierarchySubtypesParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        let indexer = Arc::clone(&self.indexer);
        blocking(move || Backend::type_hierarchy_related(&indexer, &params.item, false)).await
    }
}
