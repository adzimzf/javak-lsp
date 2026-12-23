use super::*;

pub(super) fn lens_names<'a>(
    node: &'a crate::parser::Syn,
    names: &mut Vec<&'a crate::parser::Syn>,
) {
    // What Lombok generates has no lens, as in jdtls.
    for child in node.children.iter().filter(|child| {
        !child.is_generated() && !crate::feature::semantic::is_lombok_generated(child)
    }) {
        let is_type = crate::feature::semantic::is_type_declaration(child);
        let is_member = matches!(
            child.kind.as_str(),
            "method_declaration"
                | "constructor_declaration"
                | "compact_constructor_declaration"
                | "annotation_type_element_declaration"
        );
        let name = child.child("name");
        // A type's lens follows those of what it declares, as in jdtls.
        if is_member && let Some(name) = name {
            names.push(name);
        }
        // Into a type's body, never into a member's.
        let container = matches!(
            child.kind.as_str(),
            "class_body"
                | "interface_body"
                | "enum_body"
                | "enum_body_declarations"
                | "annotation_type_body"
        ) || is_type;
        if container {
            lens_names(child, names);
        }
        if is_type && let Some(name) = name {
            names.push(name);
        }
    }
}

pub(super) fn folding_range(fold: Fold) -> FoldingRange {
    FoldingRange {
        start_line: fold.first_line,
        end_line: fold.last_line,
        kind: fold.kind.map(|kind| match kind {
            FoldKind::Comment => FoldingRangeKind::Comment,
            FoldKind::Imports => FoldingRangeKind::Imports,
            FoldKind::Region => FoldingRangeKind::Region,
        }),
        ..FoldingRange::default()
    }
}

#[allow(deprecated)]
pub(super) fn symbol_of(entry: Outline) -> DocumentSymbol {
    let selection = Range {
        start: lsp_position(entry.selection),
        end: lsp_position(entry.selection),
    };
    DocumentSymbol {
        name: entry.name,
        detail: None,
        kind: symbol_kind(entry.kind),
        tags: None,
        deprecated: None,
        range: Range {
            start: lsp_position(entry.start),
            end: lsp_position(entry.end),
        },
        selection_range: selection,
        children: None,
    }
}

#[allow(deprecated)]
pub(super) fn java_symbol(symbol: crate::feature::outline::Symbol, tags: bool) -> DocumentSymbol {
    use crate::feature::outline::Kind as Outlined;
    let kind = match symbol.kind {
        Outlined::Package => SymbolKind::PACKAGE,
        Outlined::Class => SymbolKind::CLASS,
        Outlined::Interface => SymbolKind::INTERFACE,
        Outlined::Enum => SymbolKind::ENUM,
        Outlined::EnumMember => SymbolKind::ENUM_MEMBER,
        Outlined::Field => SymbolKind::FIELD,
        Outlined::Constant => SymbolKind::CONSTANT,
        Outlined::Method => SymbolKind::METHOD,
        Outlined::Constructor => SymbolKind::CONSTRUCTOR,
    };
    let children: Vec<DocumentSymbol> = symbol
        .children
        .into_iter()
        .map(|child| java_symbol(child, tags))
        .collect();
    DocumentSymbol {
        name: symbol.name,
        detail: symbol.detail,
        kind,
        tags: (symbol.deprecated && tags).then(|| vec![SymbolTag::DEPRECATED]),
        deprecated: (symbol.deprecated && !tags).then_some(true),
        range: Range {
            start: lsp_position(symbol.start),
            end: lsp_position(symbol.end),
        },
        selection_range: Range {
            start: lsp_position(symbol.selection.0),
            end: lsp_position(symbol.selection.1),
        },
        children: (!children.is_empty()).then_some(children),
    }
}

pub(super) fn symbol_kind(kind: Kind) -> SymbolKind {
    match kind {
        Kind::Class => SymbolKind::CLASS,
        Kind::Interface => SymbolKind::INTERFACE,
        Kind::Enum => SymbolKind::ENUM,
        Kind::EnumMember => SymbolKind::ENUM_MEMBER,
        Kind::Field => SymbolKind::FIELD,
        Kind::Constant => SymbolKind::CONSTANT,
        Kind::Method => SymbolKind::METHOD,
        Kind::Constructor => SymbolKind::CONSTRUCTOR,
        Kind::Property => SymbolKind::PROPERTY,
        Kind::Variable => SymbolKind::VARIABLE,
        Kind::Function => SymbolKind::FUNCTION,
        Kind::Object => SymbolKind::OBJECT,
    }
}

pub(super) fn symbol_now(
    indexer: &Indexer,
    params: WorkspaceSymbolParams,
) -> Result<Option<Vec<SymbolInformation>>> {
    let mut symbols = indexer.types_matching(&params.query);
    // jdtls lists the libraries' types too.
    #[allow(deprecated)]
    symbols.extend(
        indexer
            .libraries
            .types_matching(&params.query)
            .into_iter()
            .map(|declared| {
                use crate::indexer::words::TypeKind;
                let start = tower_lsp::lsp_types::Position {
                    line: declared.line,
                    character: declared.column,
                };
                SymbolInformation {
                    name: declared.name,
                    kind: match declared.kind {
                        TypeKind::Interface | TypeKind::Annotation => SymbolKind::INTERFACE,
                        TypeKind::Enum => SymbolKind::ENUM,
                        TypeKind::Class | TypeKind::Record => SymbolKind::CLASS,
                    },
                    tags: None,
                    deprecated: None,
                    location: Location {
                        uri: declared.uri,
                        range: Range { start, end: start },
                    },
                    container_name: Some(declared.container),
                }
            }),
    );
    // Nothing found is `null`, as jdtls says it.
    Ok((!symbols.is_empty()).then_some(symbols))
}

impl Backend {
    pub(super) async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        let uri = params.text_document.uri;
        let Some(text) = self.indexer.text(&uri) else {
            return Ok(None);
        };
        let language = self.indexer.language(&uri).unwrap_or(FALLBACK_LANGUAGE);
        if protocol(language).follows_jdtls() {
            let tree = self.indexer.syntax(language).tree(&text);
            let tags = self.symbol_tags.load(Ordering::Relaxed);
            let symbols = crate::feature::outline::java(&tree)
                .into_iter()
                .map(|symbol| java_symbol(symbol, tags))
                .collect();
            return Ok(Some(DocumentSymbolResponse::Nested(symbols)));
        }
        let symbols: Vec<DocumentSymbol> = self
            .indexer
            .syntax(language)
            .outline(&text)
            .into_iter()
            .map(symbol_of)
            .collect();
        Ok(Some(DocumentSymbolResponse::Nested(symbols)))
    }

    pub(super) async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        // Searches the libraries: off the request loop, so that other
        // requests are answered meanwhile.
        let indexer = Arc::clone(&self.indexer);
        blocking(move || symbol_now(&indexer, params)).await
    }

    pub(super) async fn folding_range(
        &self,
        params: FoldingRangeParams,
    ) -> Result<Option<Vec<FoldingRange>>> {
        let uri = params.text_document.uri;
        let Some(text) = self.indexer.text(&uri) else {
            return Ok(None);
        };
        let language = self.indexer.language(&uri).unwrap_or(FALLBACK_LANGUAGE);
        let folds = self.indexer.syntax(language).folds(&text);
        Ok(Some(folds.into_iter().map(folding_range).collect()))
    }
}
