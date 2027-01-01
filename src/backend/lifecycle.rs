use super::*;

/// The language of an opened document: the client's language id, else
/// the file's extension, else Java.
pub(super) fn language_of(id: &str, uri: &Url) -> Language {
    Language::ALL
        .into_iter()
        .find(|language| protocol(*language).language_id() == id)
        .or_else(|| Language::of_path(uri.path()))
        .unwrap_or(FALLBACK_LANGUAGE)
}

/// The files the server is told about when they change: the build files,
/// whose change can change the dependencies, and the source files, which
/// the server reads from disk while no editor has them open.
pub(super) const WATCHED_GLOBS: &[&str] = &[
    "**/*.java",
    "**/*.kt",
    "**/build.gradle",
    "**/build.gradle.kts",
    "**/settings.gradle",
    "**/settings.gradle.kts",
    "**/gradle.properties",
    "**/gradle-wrapper.properties",
    "**/*.versions.toml",
    "**/pom.xml",
];

impl Backend {
    pub(super) async fn initialize(&self, params: InitializeParams) -> Result<InitializeResult> {
        self.dependencies
            .configure(params.initialization_options.as_ref());
        self.debug.configure(params.initialization_options.as_ref());
        let tags = params
            .capabilities
            .text_document
            .as_ref()
            .and_then(|document| document.document_symbol.as_ref())
            .and_then(|symbols| symbols.tag_support.as_ref())
            .is_some_and(|support| support.value_set.contains(&SymbolTag::DEPRECATED));
        self.symbol_tags.store(tags, Ordering::Relaxed);
        let completion_defaults = completion_list::client_reads_defaults(&params.capabilities);
        self.completion_defaults
            .store(completion_defaults, Ordering::Relaxed);
        let diagnostic_tags = params
            .capabilities
            .text_document
            .as_ref()
            .and_then(|document| document.publish_diagnostics.as_ref())
            .and_then(|diagnostics| diagnostics.tag_support.as_ref())
            .is_some_and(|support| support.value_set.contains(&DiagnosticTag::UNNECESSARY));
        self.diagnostic_tags
            .store(diagnostic_tags, Ordering::Relaxed);
        let renames_files = params
            .capabilities
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.workspace_edit.as_ref())
            .is_some_and(|edit| {
                edit.document_changes == Some(true)
                    && edit.resource_operations.as_ref().is_some_and(|operations| {
                        operations.contains(&ResourceOperationKind::Rename)
                    })
            });
        self.renames_files.store(renames_files, Ordering::Relaxed);
        let edits_by_document = params
            .capabilities
            .workspace
            .as_ref()
            .and_then(|workspace| workspace.workspace_edit.as_ref())
            .is_some_and(|edit| edit.document_changes == Some(true));
        self.edits_by_document
            .store(edits_by_document, Ordering::Relaxed);
        let progress = params
            .capabilities
            .window
            .as_ref()
            .and_then(|window| window.work_done_progress)
            .unwrap_or(false);
        self.work_done_progress.store(progress, Ordering::Relaxed);
        self.dependencies.show_progress(progress);
        if !self.indexer.workspace_pinned.load(Ordering::Relaxed)
            && let Some(root) = params
                .root_uri
                .as_ref()
                .and_then(|uri| uri.to_file_path().ok())
        {
            let _ = self.indexer.workspace_root.set(root);
        }
        // jdtls compiles the whole project, not only what is open: a name
        // resolves into a file no editor has opened yet.
        let indexer = Arc::clone(&self.indexer);
        let _ = tokio::task::spawn_blocking(move || {
            indexer.read_projects();
            indexer.read_workspace()
        })
        .await;
        let indexer = Arc::clone(&self.indexer);
        tokio::task::spawn_blocking(move || indexer.list_declared_names());
        Ok(InitializeResult {
            capabilities: ServerCapabilities {
                text_document_sync: Some(TextDocumentSyncCapability::Options(
                    TextDocumentSyncOptions {
                        open_close: Some(true),
                        change: Some(TextDocumentSyncKind::FULL),
                        save: Some(TextDocumentSyncSaveOptions::Supported(true)),
                        ..TextDocumentSyncOptions::default()
                    },
                )),
                document_symbol_provider: Some(OneOf::Left(true)),
                workspace_symbol_provider: Some(OneOf::Left(true)),
                definition_provider: Some(OneOf::Left(true)),
                declaration_provider: Some(DeclarationCapability::Simple(true)),
                hover_provider: Some(HoverProviderCapability::Simple(true)),
                signature_help_provider: Some(SignatureHelpOptions {
                    trigger_characters: Some(vec!["(".to_owned(), ",".to_owned()]),
                    ..SignatureHelpOptions::default()
                }),
                references_provider: Some(OneOf::Left(true)),
                implementation_provider: Some(ImplementationProviderCapability::Simple(true)),
                document_highlight_provider: Some(OneOf::Left(true)),
                type_definition_provider: Some(TypeDefinitionProviderCapability::Simple(true)),
                rename_provider: Some(OneOf::Right(RenameOptions {
                    prepare_provider: Some(true),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                })),
                completion_provider: Some(CompletionOptions {
                    trigger_characters: Some(vec![".".to_owned()]),
                    resolve_provider: Some(true),
                    ..CompletionOptions::default()
                }),
                folding_range_provider: Some(FoldingRangeProviderCapability::Simple(true)),
                selection_range_provider: Some(SelectionRangeProviderCapability::Simple(true)),
                code_action_provider: Some(CodeActionProviderCapability::Simple(true)),
                code_lens_provider: Some(CodeLensOptions {
                    resolve_provider: Some(true),
                }),
                inlay_hint_provider: Some(OneOf::Left(true)),
                semantic_tokens_provider: Some(
                    SemanticTokensServerCapabilities::SemanticTokensOptions(
                        SemanticTokensOptions {
                            legend: SemanticTokensLegend {
                                token_types: crate::feature::semantic::TOKEN_TYPES
                                    .iter()
                                    .map(|name| SemanticTokenType::new(name))
                                    .collect(),
                                token_modifiers: crate::feature::semantic::TOKEN_MODIFIERS
                                    .iter()
                                    .map(|name| SemanticTokenModifier::new(name))
                                    .collect(),
                            },
                            full: Some(SemanticTokensFullOptions::Bool(true)),
                            range: Some(false),
                            ..SemanticTokensOptions::default()
                        },
                    ),
                ),
                document_formatting_provider: Some(OneOf::Left(true)),
                document_range_formatting_provider: Some(OneOf::Left(true)),
                call_hierarchy_provider: Some(CallHierarchyServerCapability::Simple(true)),
                execute_command_provider: Some(ExecuteCommandOptions {
                    commands: debug_commands::COMMANDS
                        .iter()
                        .copied()
                        .chain(completion_defaults.then_some(completion_list::ON_DID_SELECT))
                        .chain([KOTLIN_APPLY])
                        .map(str::to_owned)
                        .collect(),
                    work_done_progress_options: WorkDoneProgressOptions::default(),
                }),
                diagnostic_provider: Some(DiagnosticServerCapabilities::Options(
                    DiagnosticOptions {
                        inter_file_dependencies: false,
                        workspace_diagnostics: false,
                        ..DiagnosticOptions::default()
                    },
                )),
                ..ServerCapabilities::default()
            },
            ..InitializeResult::default()
        })
    }

    pub(super) async fn initialized(&self, _params: InitializedParams) {
        let watchers = WATCHED_GLOBS
            .iter()
            .map(|glob| FileSystemWatcher {
                glob_pattern: GlobPattern::String((*glob).to_owned()),
                kind: None,
            })
            .collect();
        let registration = Registration {
            id: "javak-lsp-build-files".to_owned(),
            method: "workspace/didChangeWatchedFiles".to_owned(),
            register_options: serde_json::to_value(DidChangeWatchedFilesRegistrationOptions {
                watchers,
            })
            .ok(),
        };
        let indexer = Arc::clone(&self.indexer);
        let client = self.client.clone();
        let dependencies = Arc::clone(&self.dependencies);
        // Registering waits on the client; the sync does not.
        tokio::spawn(async move {
            let _ = client.register_capability(vec![registration]).await;
        });
        dependencies.start(indexer, self.client.clone());
    }

    pub(super) async fn did_change_watched_files(&self, params: DidChangeWatchedFilesParams) {
        let build_file_changed = params.changes.iter().any(|change| {
            change
                .uri
                .to_file_path()
                .is_ok_and(|path| DependencySync::is_build_file(&path))
        });
        for change in &params.changes {
            self.indexer.reread(&change.uri);
        }
        if build_file_changed {
            self.build_file_changed().await;
        }
    }

    pub(super) async fn did_save(&self, params: DidSaveTextDocumentParams) {
        let uri = params.text_document.uri;
        if !self.indexer.libraries.is_class_view(&uri) {
            self.indexer.reread(&uri);
        }
        if uri
            .to_file_path()
            .is_ok_and(|path| DependencySync::is_build_file(&path))
        {
            self.build_file_changed().await;
        }
    }

    /// jdtls' debug plugin's delegate commands, which nvim-jdtls, Zed and
    /// vscode-java-debug drive a debug session with.
    pub(super) async fn execute_command(
        &self,
        params: ExecuteCommandParams,
    ) -> Result<Option<Value>> {
        // A completion item was chosen: jdtls learns from it, there is
        // nothing here to learn.
        if params.command == completion_list::ON_DID_SELECT {
            return Ok(None);
        }
        if params.command == KOTLIN_APPLY {
            self.apply_kotlin_completion(&params.arguments).await;
            return Ok(None);
        }
        match self.debug.execute(&params.command, &params.arguments).await {
            CommandOutcome::Answered(value) => Ok(Some(value)),
            CommandOutcome::Failed(reason) => Err(tower_lsp::jsonrpc::Error {
                code: tower_lsp::jsonrpc::ErrorCode::InternalError,
                message: reason.into(),
                data: None,
            }),
            CommandOutcome::NotDebugCommand => Err(tower_lsp::jsonrpc::Error::method_not_found()),
        }
    }

    pub(super) async fn shutdown(&self) -> Result<()> {
        Ok(())
    }

    pub(super) async fn did_open(&self, params: DidOpenTextDocumentParams) {
        let document = params.text_document;
        // An indexed view would be a second class of its name.
        if self.indexer.libraries.is_class_view(&document.uri) {
            return;
        }
        let language = language_of(&document.language_id, &document.uri);
        let version = document.version;
        self.indexer
            .open(document.uri.clone(), document.text, language);
        self.indexer.set_version(&document.uri, version);
        self.publisher.publish(document.uri);
    }

    pub(super) async fn did_change(&self, params: DidChangeTextDocumentParams) {
        let uri = params.text_document.uri;
        let version = params.text_document.version;
        if self.indexer.libraries.is_class_view(&uri) {
            return;
        }
        if let Some(change) = params.content_changes.into_iter().next_back() {
            self.indexer.change(&uri, change.text);
        }
        self.indexer.set_version(&uri, version);
        self.publisher.publish(uri);
    }

    pub(super) async fn did_close(&self, params: DidCloseTextDocumentParams) {
        self.indexer.close(&params.text_document.uri);
        self.publisher.forget(&params.text_document.uri);
    }
}
