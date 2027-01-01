//! The LSP server: every request is answered out of the parser's view of
//! the open files and the libraries they name. How the protocol names a
//! language is behind [`LanguageProtocol`], implemented in `java` and
//! `kotlin`; dependency sync runs from [`dependencies`].

mod completion_items;
mod completion_list;
mod convert;
mod definition;
mod dependencies;
mod diagnostics;
mod document;
mod hierarchy;
pub mod java;
pub mod kotlin;
mod lifecycle;
mod progress;
mod publisher;
mod references;
mod rename;
pub mod service;
mod symbols;

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use tower_lsp::jsonrpc::Result;
use tower_lsp::lsp_types::*;
use tower_lsp::{Client, LanguageServer};

use crate::debugger::commands::{self as debug_commands, CommandOutcome, DebugCommands};
use crate::editorconfig;
use crate::feature::call_hierarchy;
use crate::feature::features;
use crate::feature::format;
use crate::feature::highlight;
use crate::feature::semantic::{Found, Snapshot, compiler};
use crate::indexer::Indexer;
use crate::language::Language;
use crate::parser::{Finding, Fold, FoldKind, Kind, Position};
use dependencies::DependencySync;
use tower_lsp::lsp_types::Position as Position2;

use completion_items::KOTLIN_APPLY;
use convert::*;
use definition::*;
use diagnostics::*;
use hierarchy::*;
use publisher::Publisher;
use symbols::*;

/// How the protocol names a language.
pub trait LanguageProtocol: Send + Sync {
    /// The `languageId` a client opens its documents with, and the
    /// language of the code blocks the server answers with.
    fn language_id(&self) -> &'static str;
    /// Whether requests are answered as jdtls answers them: the rename,
    /// type hierarchy, formatting, signature help, outline and the other
    /// requests only the Java server answers.
    fn follows_jdtls(&self) -> bool {
        false
    }
    /// Whether a rename is answered as documentChanges with the version of each open file, as the Kotlin LSP does.
    fn renames_by_document_version(&self) -> bool {
        false
    }
    /// Whether a rename edit leaves out what the old and the new name share at the start and at the end, as the Kotlin LSP does.
    fn sends_smallest_rename_edits(&self) -> bool {
        false
    }
    /// Whether renaming an override of a library's member renames that declaration alone and removes its `override` modifier, as the Kotlin LSP does.
    fn renames_override_of_library_alone(&self) -> bool {
        false
    }
    /// Whether document symbols send `deprecated` on every symbol, false included.
    fn always_says_deprecated(&self) -> bool {
        false
    }
    /// Whether renaming a top-level type moves the file named after it.
    /// `alone` says the type is the only declaration of its file.
    fn moves_file_with_type(&self, _alone: bool) -> bool {
        false
    }
    /// What hover answers with the declaration's header and documentation, where the server this language matches writes them as Markdown. `None` where the code block of the header stands.
    fn hover_markup(&self, _header: &str, _documentation: Option<&str>) -> Option<String> {
        None
    }
    /// Whether a definition in a library class that has a class view is
    /// answered with its place in that view, not in the library's source.
    fn opens_class_files_as_declared(&self) -> bool {
        false
    }
    /// A syntax error as the server this language matches words it.
    fn syntax_problem(&self, _diagnostic: &mut Diagnostic) {}
    /// Whether the references list the declaration before its uses.
    fn lists_declaration_first(&self) -> bool {
        false
    }
    /// What is said where the package declared is not the one the file's
    /// place in the source tree gives.
    fn package_mismatch(
        &self,
        text: &str,
        declared: Option<String>,
        expected: &str,
        declares_nothing: bool,
    ) -> Option<Diagnostic>;
}

/// The language a file is read as when nothing says which it is.
const FALLBACK_LANGUAGE: Language = Language::Java;

/// The protocol names of a language.
pub fn protocol(language: Language) -> &'static dyn LanguageProtocol {
    match language {
        Language::Java => &java::Java,
        Language::Kotlin => &kotlin::Kotlin,
    }
}

pub fn backend_over(indexer: Arc<Indexer>, client: Client) -> Backend {
    let indexer_for_debug = Arc::clone(&indexer);
    let diagnostic_tags = Arc::new(AtomicBool::new(false));
    let publisher = Arc::new(Publisher::new(
        Arc::clone(&indexer),
        client.clone(),
        Arc::clone(&diagnostic_tags),
    ));
    let dependencies = Arc::new(DependencySync::default());
    // What was said of the open files while the libraries were not indexed
    // (an unknown supertype, a missing import) is said again once they are.
    {
        let (indexer, publisher) = (Arc::clone(&indexer), Arc::clone(&publisher));
        dependencies.on_indexed(move || {
            for uri in indexer.open_uris() {
                publisher.publish(uri);
            }
        });
    }
    Backend {
        indexer,
        client,
        publisher,
        dependencies,
        debug: Arc::new(DebugCommands::new(indexer_for_debug)),
        symbol_tags: AtomicBool::new(false),
        diagnostic_tags,
        renames_files: AtomicBool::new(false),
        edits_by_document: AtomicBool::new(false),
        work_done_progress: AtomicBool::new(false),
        completion_defaults: AtomicBool::new(false),
        completion_lists: Arc::default(),
        kotlin_applies: std::sync::Mutex::default(),
    }
}

pub struct Backend {
    indexer: Arc<Indexer>,
    client: Client,
    /// Tells the client the diagnostics of the open files.
    publisher: Arc<Publisher>,
    dependencies: Arc<DependencySync>,
    /// The `vscode.java.*` commands of jdtls' debug plugin.
    debug: Arc<DebugCommands>,
    /// Whether the client reads a symbol's `tags`; one that does not is
    /// told a symbol is deprecated by its `deprecated` field, as jdtls does.
    symbol_tags: AtomicBool,
    /// Whether the client reads a diagnostic's `unnecessary` tag
    /// (`publishDiagnostics.tagSupport`): jdtls tags only for one that does.
    diagnostic_tags: Arc<AtomicBool>,
    /// Whether the client takes a file's rename in a workspace edit
    /// (`documentChanges` with the `rename` resource operation): jdtls then
    /// moves a type's file with the type.
    renames_files: AtomicBool,
    /// Whether the client takes a workspace edit as `documentChanges`:
    /// jdtls then writes its edits there.
    edits_by_document: AtomicBool,
    /// Whether the client shows `$/progress` (`window.workDoneProgress`).
    work_done_progress: AtomicBool,
    /// Whether the client reads a completion list's defaults and resolves
    /// its items, as VS Code does: jdtls then writes the list for it.
    completion_defaults: AtomicBool,
    /// The completion lists sent that way, the latest kept for resolve.
    completion_lists: Arc<completion_list::Lists>,
    /// The latest Kotlin member list: where it was asked and what each item
    /// writes there, for the command a client runs once one is chosen.
    kotlin_applies: std::sync::Mutex<Option<(Url, Position2, Vec<String>)>>,
}

impl Backend {
    /// Whether the file at `uri` is answered as jdtls answers.
    fn follows_jdtls(&self, uri: &Url) -> bool {
        self.indexer
            .language(uri)
            .is_some_and(|language| protocol(language).follows_jdtls())
    }

    /// The Java completion lists sent, which [`service`] shapes on their way out.
    pub(super) fn completion_lists(&self) -> Arc<completion_list::Lists> {
        Arc::clone(&self.completion_lists)
    }

    /// Decompile the class whose stub is at `uri`, telling the user while
    /// it runs (a second or a few: a JVM starts). Whether it was.
    async fn decompile_class_at(&self, uri: &Url) -> bool {
        let libraries = Arc::clone(&self.indexer.libraries);
        let Some(file) = libraries
            .file_at(uri)
            .filter(|file| libraries.is_undecompiled_stub(file))
        else {
            return false;
        };
        let class = file.entry.trim_end_matches(".java").replace('/', ".");
        let progress = self.begin_progress("Decompiling", &class).await;
        let (jar, entry) = (file.jar.clone(), file.entry.clone());
        let outcome = tokio::task::spawn_blocking(move || {
            crate::dependency_sync::decompile::decompile_class(&jar, &entry)
        })
        .await
        .unwrap_or_else(|error| Err(error.to_string()));
        progress.end(None).await;
        match outcome {
            Ok(_) => {
                libraries.reread(&file);
                true
            }
            Err(message) => {
                log::warn!("decompiling {class}: {message}");
                self.client
                    .show_message(
                        MessageType::WARNING,
                        format!("javak-lsp: cannot decompile {class} ({message}); showing its declarations"),
                    )
                    .await;
                false
            }
        }
    }

    /// Show `title: message` as work in progress: `$/progress` where the
    /// client shows it, else a message.
    async fn begin_progress(&self, title: &str, message: &str) -> progress::Progress {
        let enabled = self.work_done_progress.load(Ordering::Relaxed);
        if !enabled {
            self.client
                .show_message(
                    MessageType::INFO,
                    format!("javak-lsp: {title} {message}\u{2026}"),
                )
                .await;
        }
        progress::Progress::begin(&self.client, enabled, title, message, None).await
    }

    fn prepared_type_hierarchy(
        &self,
        params: TypeHierarchyPrepareParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        let at = params.text_document_position_params;
        // Both languages answer: a Kotlin class is a type of the shared
        // index, and its supertypes and subtypes cross into Java.
        let snapshot = self.indexer.snapshot();
        let Some(file) = snapshot.file(&at.text_document.uri) else {
            return Ok(None);
        };
        let item = crate::feature::type_hierarchy::item_at(&snapshot, file, cursor(at.position));
        Ok(item.map(|item| vec![type_item(&self.indexer, &snapshot, &item, None)]))
    }

    fn type_hierarchy_related(
        indexer: &Indexer,
        item: &TypeHierarchyItem,
        up: bool,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        use crate::feature::type_hierarchy as hierarchy;
        let snapshot = indexer.snapshot();
        let place = |key: &str| -> Option<(Url, Position)> {
            let data = item.data.as_ref()?.get(key)?;
            let uri = Url::parse(data.get("uri")?.as_str()?).ok()?;
            let at = Position {
                line: data.get("line")?.as_u64()? as u32,
                column: data.get("character")?.as_u64()? as u32,
            };
            Some((uri, at))
        };
        let Some((uri, at)) = place("type") else {
            return Ok(None);
        };
        let Some(of) = snapshot.declaration_at(&uri, at) else {
            return Ok(None);
        };
        // The method asked about first, which every expansion matches.
        let target = place("method").and_then(|(uri, at)| snapshot.declaration_at(&uri, at));
        let method = target.as_ref().and_then(|target| {
            if (&target.file.uri, target.selection()) == (&of.file.uri, of.selection()) {
                return Some(target.clone());
            }
            None
        });
        let of = match &method {
            Some(method) => hierarchy::owner(method).unwrap_or(of),
            None => of,
        };
        let asked = hierarchy::Item {
            of,
            method: method.or_else(|| target.clone()),
            without_method: false,
        };
        let related = if up {
            hierarchy::supertypes(&snapshot, &asked)
        } else {
            let mut below = hierarchy::subtypes(&snapshot, &asked);
            // A file no build compiles is in jdtls's invisible project,
            // whose one source folder is the one its package implies: a
            // subtype in another such folder is in no project it sees.
            if !indexer.on_source_root(&asked.of.file.uri) {
                let root = package_root(&snapshot, asked.of.file);
                below.retain(|related| {
                    related.of.file.library || package_root(&snapshot, related.of.file) == root
                });
            }
            below
        };
        Ok(Some(
            related
                .iter()
                .map(|related| type_item(indexer, &snapshot, related, target.as_ref()))
                .collect(),
        ))
    }

    /// The edits that format a file, or the lines `range` touches.
    fn formatted(
        &self,
        uri: &Url,
        options: &FormattingOptions,
        range: Option<(Position, Position)>,
    ) -> Option<Vec<TextEdit>> {
        let text = self.indexer.text(uri)?;
        let language = self.indexer.language(uri)?;
        let max_line_length = uri.to_file_path().map_or(
            editorconfig::DEFAULT_MAX_LINE_LENGTH,
            |path| editorconfig::max_line_length(&path),
        );
        let indent_size = uri
            .to_file_path()
            .map_or(editorconfig::DEFAULT_INDENT_SIZE, |path| {
                editorconfig::indent_size(&path)
            });
        let options = format::Options {
            tab_size: options.tab_size.max(1) as usize,
            insert_spaces: options.insert_spaces,
            max_line_length,
            indent_size,
        };
        let edits = features(language)
            .format(&text, options, range)?
            .into_iter()
            .map(|edit| TextEdit {
                range: span_range((edit.start, edit.end)),
                new_text: edit.text,
            })
            .collect();
        Some(edits)
    }

    /// Everything the server has to say about one file: its syntax errors;
    /// where its path names a package it does not declare, that; what it
    /// writes that the project's Java level does not have; the calls no
    /// method of their name can take; and what else the Eclipse compiler
    /// says of its text ([`compiler::reports`]).
    fn diagnostics(&self, uri: &Url) -> Vec<Diagnostic> {
        diagnostics(
            &self.indexer,
            self.diagnostic_tags.load(Ordering::Relaxed),
            uri,
        )
    }

    /// A build file changed: its source level may have, and the
    /// dependencies it names.
    async fn build_file_changed(&self) {
        self.indexer.read_projects();
        self.dependencies
            .start(Arc::clone(&self.indexer), self.client.clone());
        for uri in self.indexer.open_uris() {
            self.publisher.publish(uri);
        }
    }
}

#[tower_lsp::async_trait]
impl LanguageServer for Backend {
    async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        Backend::initialize(self, params).await
    }
    async fn initialized(&self, _params: InitializedParams) {
        Backend::initialized(self, _params).await
    }
    async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        Backend::did_change_watched_files(self, params).await
    }
    async fn did_save(&self, params: DidSaveTextDocumentParams) {
        Backend::did_save(self, params).await
    }
    async fn execute_command(&self, params: ExecuteCommandParams) -> Result<Option<Value>> {
        Backend::execute_command(self, params).await
    }
    async fn shutdown(&self) -> Result<()> {
        Backend::shutdown(self).await
    }
    async fn did_open(&self, params: DidOpenTextDocumentParams) {
        Backend::did_open(self, params).await
    }
    async fn did_change(&self, params: DidChangeTextDocumentParams) {
        Backend::did_change(self, params).await
    }
    async fn did_close(&self, params: DidCloseTextDocumentParams) {
        Backend::did_close(self, params).await
    }
    async fn diagnostic(
        &self,
        params: DocumentDiagnosticParams,
    ) -> Result<DocumentDiagnosticReportResult> {
        Backend::diagnostic(self, params).await
    }
    async fn document_symbol(
        &self,
        params: DocumentSymbolParams,
    ) -> Result<Option<DocumentSymbolResponse>> {
        Backend::document_symbol(self, params).await
    }
    async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        Backend::goto_definition(self, params).await
    }
    async fn goto_declaration(
        &self,
        params: request::GotoDeclarationParams,
    ) -> Result<Option<request::GotoDeclarationResponse>> {
        Backend::goto_declaration(self, params).await
    }
    async fn goto_type_definition(
        &self,
        params: request::GotoTypeDefinitionParams,
    ) -> Result<Option<request::GotoTypeDefinitionResponse>> {
        Backend::goto_type_definition(self, params).await
    }
    async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        Backend::hover(self, params).await
    }
    async fn goto_implementation(
        &self,
        params: request::GotoImplementationParams,
    ) -> Result<Option<request::GotoImplementationResponse>> {
        Backend::goto_implementation(self, params).await
    }
    async fn references(&self, params: ReferenceParams) -> Result<Option<Vec<Location>>> {
        Backend::references(self, params).await
    }
    async fn document_highlight(
        &self,
        params: DocumentHighlightParams,
    ) -> Result<Option<Vec<DocumentHighlight>>> {
        Backend::document_highlight(self, params).await
    }
    async fn rename(&self, params: RenameParams) -> Result<Option<WorkspaceEdit>> {
        Backend::rename(self, params).await
    }
    async fn signature_help(&self, params: SignatureHelpParams) -> Result<Option<SignatureHelp>> {
        Backend::signature_help(self, params).await
    }
    async fn completion_resolve(&self, item: CompletionItem) -> Result<CompletionItem> {
        Backend::completion_resolve(self, item).await
    }
    async fn completion(&self, params: CompletionParams) -> Result<Option<CompletionResponse>> {
        Backend::completion(self, params).await
    }
    async fn prepare_rename(
        &self,
        params: TextDocumentPositionParams,
    ) -> Result<Option<PrepareRenameResponse>> {
        Backend::prepare_rename(self, params).await
    }
    async fn symbol(
        &self,
        params: WorkspaceSymbolParams,
    ) -> Result<Option<Vec<SymbolInformation>>> {
        Backend::symbol(self, params).await
    }
    async fn prepare_call_hierarchy(
        &self,
        params: CallHierarchyPrepareParams,
    ) -> Result<Option<Vec<CallHierarchyItem>>> {
        Backend::prepare_call_hierarchy(self, params).await
    }
    async fn incoming_calls(
        &self,
        params: CallHierarchyIncomingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyIncomingCall>>> {
        Backend::incoming_calls(self, params).await
    }
    async fn outgoing_calls(
        &self,
        params: CallHierarchyOutgoingCallsParams,
    ) -> Result<Option<Vec<CallHierarchyOutgoingCall>>> {
        Backend::outgoing_calls(self, params).await
    }
    async fn folding_range(&self, params: FoldingRangeParams) -> Result<Option<Vec<FoldingRange>>> {
        Backend::folding_range(self, params).await
    }
    async fn code_lens(&self, params: CodeLensParams) -> Result<Option<Vec<CodeLens>>> {
        Backend::code_lens(self, params).await
    }
    async fn code_lens_resolve(&self, lens: CodeLens) -> Result<CodeLens> {
        Backend::code_lens_resolve(self, lens).await
    }
    async fn code_action(&self, params: CodeActionParams) -> Result<Option<CodeActionResponse>> {
        Backend::code_action(self, params).await
    }
    async fn semantic_tokens_full(
        &self,
        params: SemanticTokensParams,
    ) -> Result<Option<SemanticTokensResult>> {
        Backend::semantic_tokens_full(self, params).await
    }
    async fn inlay_hint(&self, params: InlayHintParams) -> Result<Option<Vec<InlayHint>>> {
        Backend::inlay_hint(self, params).await
    }
    async fn prepare_type_hierarchy(
        &self,
        params: TypeHierarchyPrepareParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        Backend::prepare_type_hierarchy(self, params).await
    }
    async fn supertypes(
        &self,
        params: TypeHierarchySupertypesParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        Backend::supertypes(self, params).await
    }
    async fn subtypes(
        &self,
        params: TypeHierarchySubtypesParams,
    ) -> Result<Option<Vec<TypeHierarchyItem>>> {
        Backend::subtypes(self, params).await
    }
    async fn selection_range(
        &self,
        params: SelectionRangeParams,
    ) -> Result<Option<Vec<SelectionRange>>> {
        Backend::selection_range(self, params).await
    }
    async fn formatting(&self, params: DocumentFormattingParams) -> Result<Option<Vec<TextEdit>>> {
        Backend::formatting(self, params).await
    }
    async fn range_formatting(
        &self,
        params: DocumentRangeFormattingParams,
    ) -> Result<Option<Vec<TextEdit>>> {
        Backend::range_formatting(self, params).await
    }
}

#[cfg(test)]
mod library_jar_tests {
    use super::*;

    #[test]
    fn the_jar_is_named_after_the_folder_its_sources_were_extracted_to() {
        let uri = Url::parse("file:///root/.cache/javak-lsp/sources/spring-web-5.3.39-sources-80ce69cb1191dcb6/org/A.java").unwrap();
        assert_eq!(
            library_jar_name(&uri).as_deref(),
            Some("spring-web-5.3.39.jar")
        );
        let jdk =
            Url::parse("file:///root/.cache/javak-lsp/sources/src-1234/java.base/java/A.java")
                .unwrap();
        assert_eq!(library_jar_name(&jdk), None);
    }
}
