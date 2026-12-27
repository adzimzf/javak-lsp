use super::*;
use crate::editorconfig;
use crate::feature::java::view_place::Wanted;
use crate::indexer::library::{Libraries, LibraryFile};

#[cfg(test)]
#[path = "definition_tests.rs"]
mod tests;

/// Whether the name at `at` is called as `super.name(…)`.
pub(super) fn is_super_call(
    snapshot: &crate::feature::semantic::Snapshot,
    uri: &Url,
    at: Position,
) -> bool {
    let Some(file) = snapshot.file(uri) else {
        return false;
    };
    crate::feature::semantic::path_to(&file.tree, at)
        .iter()
        .rev()
        .find(|node| node.kind == "method_invocation")
        .is_some_and(|call| {
            call.child("name").is_some_and(|name| name.start == at)
                && call
                    .child("object")
                    .is_some_and(|object| object.kind == "super")
        })
}

fn identifier_start(
    snapshot: &crate::feature::semantic::Snapshot,
    uri: &Url,
    at: Position,
) -> Option<Position> {
    snapshot.identifier_in(uri, at).map(|name| name.start)
}

/// Whether the name at `name` is the callee of a call: `Text(0, 1)` in
/// Kotlin calls the class `Text`, and the name is the call's `name`.
fn is_called(
    snapshot: &crate::feature::semantic::Snapshot,
    uri: &Url,
    name: Position,
) -> bool {
    let Some(file) = snapshot.file(uri) else {
        return false;
    };
    crate::feature::semantic::path_to(&file.tree, name)
        .iter()
        .rev()
        .find(|node| node.kind == "method_invocation")
        .is_some_and(|call| call.child("name").is_some_and(|callee| callee.start == name))
}

pub(super) fn as_jdtls_reports<'a>(
    snapshot: &'a crate::feature::semantic::Snapshot,
    found: &crate::feature::semantic::Found<'_>,
    uses: Vec<(&'a Url, Position)>,
) -> Vec<(&'a Url, Position)> {
    let declared_by_for = found.node.kind == "enhanced_for_statement";
    let constructor = is_constructor(found);
    let is_type = crate::feature::semantic::is_type_declaration(found.node);
    uses.into_iter()
        .filter(|(uri, at)| {
            !(declared_by_for && **uri == found.file.uri && *at == found.selection())
        })
        .map(|(uri, at)| {
            let Some(file) = snapshot.file(uri) else {
                return (uri, at);
            };
            let path = crate::feature::semantic::path_to(&file.tree, at);
            let creation = path.iter().rev().find(|node| {
                node.kind == "object_creation_expression"
                    && node.child("type").is_some_and(|created| created.covers(at))
            });
            if let Some(creation) = creation.filter(|_| constructor) {
                return (uri, creation.start);
            }
            let import = path.iter().find(|node| node.kind == "import_declaration");
            let name = import.and_then(|import| {
                import
                    .children
                    .iter()
                    .find(|child| matches!(child.kind.as_str(), "scoped_identifier" | "identifier"))
            });
            if let Some(name) = name {
                return (uri, name.start);
            }
            // A type named with its qualifier (`org.demo.Shape`,
            // `Outer.Inner`) is reported from where the qualifier starts.
            if is_type {
                let qualified = path.iter().rev().find(|node| {
                    matches!(
                        node.kind.as_str(),
                        "scoped_type_identifier" | "scoped_identifier" | "field_access"
                    ) && node.children.last().is_some_and(|last| last.start == at)
                        && node.text.chars().all(|character| {
                            character.is_alphanumeric()
                                || matches!(character, '_' | '$' | '.')
                                || character.is_whitespace()
                        })
                });
                if let Some(qualified) = qualified {
                    return (uri, qualified.start);
                }
            }
            (uri, at)
        })
        .collect()
}

pub(super) fn highlighted(place: highlight::Highlight) -> DocumentHighlight {
    DocumentHighlight {
        range: Range {
            start: lsp_position(place.start),
            end: lsp_position(place.end),
        },
        kind: Some(if place.write {
            DocumentHighlightKind::WRITE
        } else {
            DocumentHighlightKind::READ
        }),
    }
}

pub(super) fn goto_implementation_now(
    indexer: &Indexer,
    params: request::GotoImplementationParams,
) -> Result<Option<request::GotoImplementationResponse>> {
    let at = params.text_document_position_params;
    let snapshot = indexer.snapshot();
    let mut places: Vec<Location> = snapshot
        .implementations_at(&at.text_document.uri, cursor(at.position))
        .into_iter()
        .map(|found| Location {
            uri: found.file.uri.clone(),
            range: name_range(found.name),
        })
        .collect();
    // The snapshot lists its files in the order of a hash map, which
    // differs from run to run; jdtls answers in the order of the files'
    // paths.
    places.sort_by(|a, b| {
        (a.uri.as_str(), a.range.start.line, a.range.start.character).cmp(&(
            b.uri.as_str(),
            b.range.start.line,
            b.range.start.character,
        ))
    });
    Ok(Some(request::GotoImplementationResponse::Array(places)))
}

/// The jar a library's source file was extracted from: its folder in the
/// cache is `<jar name without .jar>-sources-<hash>`.
pub(super) fn library_jar_name(uri: &Url) -> Option<String> {
    let mut segments = uri.path_segments()?;
    segments.find(|segment| *segment == "sources")?;
    let directory = segments.next()?;
    let (name, hash) = directory.rsplit_once("-sources-")?;
    let hashed = !hash.is_empty() && hash.chars().all(|character| character.is_ascii_hexdigit());
    hashed.then(|| format!("{name}.jar"))
}

/// Where `wanted` is in the class view of `file`, which is made if it is
/// not there yet. The Kotlin LSP indents the view as `.editorconfig` says for
/// the file that asks.
fn place_in_view(
    libraries: &Libraries,
    asking: &Url,
    file: &LibraryFile,
    wanted: &Wanted,
    length: u32,
    called: bool,
) -> Option<Location> {
    let indent_size = asking
        .to_file_path()
        .map_or(editorconfig::DEFAULT_INDENT_SIZE, |path| {
            editorconfig::indent_size(&path)
        });
    let view = libraries.class_view(file, indent_size)?;
    // A class called as `Text(0, 1)` is its constructor when there is one.
    let constructor = called
        .then(|| wanted.sole_constructor(&view.places))
        .flatten();
    let place = match constructor {
        Some(place) => place,
        None => wanted.place(&view.places)?,
    };
    Some(Location {
        uri: Url::from_file_path(&view.path).ok()?,
        range: Range {
            start: tower_lsp::lsp_types::Position::new(place.line, place.column),
            end: tower_lsp::lsp_types::Position::new(place.line, place.column + length),
        },
    })
}

impl Backend {
    pub(super) async fn goto_definition(
        &self,
        params: GotoDefinitionParams,
    ) -> Result<Option<GotoDefinitionResponse>> {
        let at = params.text_document_position_params;
        let asking = &at.text_document.uri;
        let snapshot = self.indexer.snapshot_for(asking);
        let found = snapshot
            .definition_at(asking, cursor(at.position))
            .filter(|found| {
                !(self.indexer.sees_no_module(asking)
                    && self.indexer.is_module_library(&found.file.uri))
            });
        let Some(found) = found else {
            // jdtls answers the `length` of an array with no place.
            if snapshot.array_length_at(&at.text_document.uri, cursor(at.position)) {
                return Ok(Some(GotoDefinitionResponse::Array(Vec::new())));
            }
            // The implicit `it` of a lambda: where the lambda's body begins.
            if let Some((start, end, known)) =
                snapshot.implicit_parameter_at(&at.text_document.uri, cursor(at.position))
            {
                let places = if known {
                    vec![Location {
                        uri: at.text_document.uri.clone(),
                        range: Range {
                            start: lsp_position(start),
                            end: lsp_position(end),
                        },
                    }]
                } else {
                    Vec::new()
                };
                return Ok(Some(GotoDefinitionResponse::Array(places)));
            }
            let places: Vec<Location> = snapshot
                .inapplicable_extensions_at(asking, cursor(at.position))
                .into_iter()
                .map(|found| Location {
                    uri: found.file.uri.clone(),
                    range: name_range(found.name),
                })
                .collect();
            return Ok((!places.is_empty()).then_some(GotoDefinitionResponse::Array(places)));
        };
        let in_view = self.wanted_in_class_view(&at.text_document.uri, &found);
        // The Kotlin LSP answers nothing for the accessor of a Java record.
        let at_name = identifier_start(&snapshot, &at.text_document.uri, cursor(at.position));
        let accessor = at_name.is_some_and(|name| {
            snapshot.is_record_accessor_call(&at.text_document.uri, name, &found)
        });
        // A view declares the accessor, so it is looked for there first.
        if accessor && in_view.is_none() {
            return Ok(Some(GotoDefinitionResponse::Array(Vec::new())));
        }
        let target = found.file.uri.clone();
        let mut range = name_range(found.name);
        // jdtls goes from the loop (or its label) a `break`/`continue`
        // leaves to the end of that `break`/`continue` keyword.
        if let Some(keyword) = snapshot
            .jump_at(&at.text_document.uri, cursor(at.position))
            .and_then(|jump| jump.children.first())
        {
            range = Range {
                start: lsp_position(found.node.start),
                end: lsp_position(keyword.end),
            };
        }
        let location = Location {
            uri: target.clone(),
            range,
        };
        let called = at_name.is_some_and(|name| {
            is_called(&snapshot, &at.text_document.uri, name)
        });
        drop(snapshot);
        if let Some((file, wanted, length)) = in_view {
            let libraries = Arc::clone(&self.indexer.libraries);
            let asking = at.text_document.uri.clone();
            let place = blocking(move || {
                Ok(place_in_view(
                    &libraries, &asking, &file, &wanted, length, called,
                ))
            });
            if let Some(place) = place.await? {
                return Ok(Some(GotoDefinitionResponse::Array(vec![place])));
            }
            if accessor {
                return Ok(Some(GotoDefinitionResponse::Array(Vec::new())));
            }
        }
        // A class read from its class file is decompiled when it is opened,
        // as jdtls does; then the declaration is found again in the code.
        if self.decompile_class_at(&target).await {
            let snapshot = self.indexer.snapshot_for(&at.text_document.uri);
            if let Some(found) = snapshot.declaration_at(&at.text_document.uri, cursor(at.position))
            {
                return Ok(Some(GotoDefinitionResponse::Array(vec![Location {
                    uri: found.file.uri.clone(),
                    range: name_range(found.name),
                }])));
            }
        }
        Ok(Some(GotoDefinitionResponse::Array(vec![location])))
    }

    /// What to look for in a class view to answer `asking` with `found`:
    /// the library file, the declaration and the length of its name. `None`
    /// where the asking language reads no view, or the file has none.
    fn wanted_in_class_view(
        &self,
        asking: &Url,
        found: &crate::feature::semantic::Found<'_>,
    ) -> Option<(LibraryFile, Wanted, u32)> {
        if !found.file.library
            || !protocol(self.indexer.language(asking)?).opens_class_files_as_declared()
        {
            return None;
        }
        let libraries = &self.indexer.libraries;
        let file = libraries.file_at(&found.file.uri)?;
        libraries.class_view_jar(&file.jar)?;
        let length = found.name.text.encode_utf16().count() as u32;
        Some((file, Wanted::of(found)?, length))
    }

    /// The method the one at the cursor overrides, as jdtls answers: a
    /// declaration request names nothing else.
    pub(super) async fn goto_declaration(
        &self,
        params: request::GotoDeclarationParams,
    ) -> Result<Option<request::GotoDeclarationResponse>> {
        let at = params.text_document_position_params;
        let snapshot = self.indexer.snapshot();
        let Some(found) = snapshot.declaration_at(&at.text_document.uri, cursor(at.position))
        else {
            return Ok(None);
        };
        let Some(overridden) = snapshot.overridden(&found) else {
            return Ok(None);
        };
        Ok(Some(request::GotoDeclarationResponse::Array(vec![
            Location {
                uri: overridden.file.uri.clone(),
                range: name_range(overridden.name),
            },
        ])))
    }

    pub(super) async fn goto_type_definition(
        &self,
        params: request::GotoTypeDefinitionParams,
    ) -> Result<Option<request::GotoTypeDefinitionResponse>> {
        let at = params.text_document_position_params;
        let language = self
            .indexer
            .language(&at.text_document.uri)
            .unwrap_or(FALLBACK_LANGUAGE);
        if !features(language).answers_type_definition() {
            return Ok(None);
        }
        let snapshot = self.indexer.snapshot();
        let Some(found) = snapshot.declaration_at(&at.text_document.uri, cursor(at.position))
        else {
            return Ok(None);
        };
        if protocol(language).follows_jdtls() {
            match found.node.kind.as_str() {
                // jdtls goes to the type of a variable, not of what a
                // method returns; a constructor's is its class.
                "method_declaration" => return Ok(None),
                "constructor_declaration" | "compact_constructor_declaration" => {
                    let path =
                        crate::feature::semantic::path_to(&found.file.tree, found.node.start);
                    let Some(class) = path
                        .iter()
                        .rev()
                        .find(|node| {
                            !std::ptr::eq(**node, found.node)
                                && crate::feature::semantic::is_type_declaration(node)
                        })
                        .and_then(|class| class.child("name"))
                    else {
                        return Ok(None);
                    };
                    return Ok(Some(request::GotoTypeDefinitionResponse::Array(vec![
                        Location {
                            uri: found.file.uri.clone(),
                            range: name_range(class),
                        },
                    ])));
                }
                // A type variable is a type: its own declaration.
                "type_parameter" => {
                    return Ok(Some(request::GotoTypeDefinitionResponse::Array(vec![
                        Location {
                            uri: found.file.uri.clone(),
                            range: name_range(found.name),
                        },
                    ])));
                }
                _ => {}
            }
        }
        let Some(written) = snapshot.type_of_declaration(&found) else {
            return Ok(None);
        };
        let Some(declaration) = snapshot.of_type(&written, found.file) else {
            return Ok(None);
        };
        Ok(Some(request::GotoTypeDefinitionResponse::Array(vec![
            Location {
                uri: declaration.file.uri.clone(),
                range: name_range(declaration.name),
            },
        ])))
    }

    pub(super) async fn hover(&self, params: HoverParams) -> Result<Option<Hover>> {
        let at = params.text_document_position_params;
        let snapshot = self
            .indexer
            .snapshot()
            .in_project(self.indexer.link_project_of(&at.text_document.uri));
        // A comment is read at the Java level its project compiles with.
        let java_level = |uri: &Url| self.indexer.compiler_level_of(uri);
        let Some(hover) =
            snapshot.hover_at_with(&at.text_document.uri, cursor(at.position), &java_level)
        else {
            // jdtls answers the `length` of an array with an empty text.
            if snapshot.array_length_at(&at.text_document.uri, cursor(at.position)) {
                return Ok(Some(Hover {
                    contents: HoverContents::Scalar(MarkedString::String(String::new())),
                    range: None,
                }));
            }
            let package = snapshot.package_at(&at.text_document.uri, cursor(at.position));
            return Ok(package.map(|package| {
                // A package only the JDK has says which JDK and module.
                let source = snapshot
                    .libraries()
                    .filter(|_| !snapshot.workspace_has_package(&package))
                    .and_then(|libraries| {
                        Some((
                            libraries.jdk_module_of_package(&package)?,
                            libraries.jdk_version()?,
                        ))
                    })
                    .map(|(module, version)| {
                        MarkedString::String(format!("Source: *Java {version} (module: {module})*"))
                    });
                let name = MarkedString::LanguageString(LanguageString {
                    language: "java".to_owned(),
                    value: package,
                });
                Hover {
                    contents: HoverContents::Array(std::iter::once(name).chain(source).collect()),
                    range: None,
                }
            }));
        };
        // A declaration read as another language has it is worded by the
        // language of the file asked from.
        let shown = match snapshot.file(&at.text_document.uri) {
            Some(asking) if hover.in_asking_language => asking.language,
            _ => hover.found.file.language,
        };
        // A Kotlin file reads a Java declaration as the Kotlin LSP writes it.
        if hover.found.file.language == crate::language::Language::Java
            && let Some(requesting) = snapshot.file(&at.text_document.uri)
            && requesting.language != hover.found.file.language
            && let Some(markup) =
                crate::feature::features(requesting.language).java_hover(&snapshot, &hover.found)
        {
            let range = snapshot
                .identifier_in(&at.text_document.uri, cursor(at.position))
                .map(name_range);
            return Ok(Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: markup,
                }),
                range,
            }));
        }
        if let Some(markup) =
            protocol(shown).hover_markup(&hover.signature, hover.documentation.as_deref())
        {
            let range = snapshot
                .identifier_in(&at.text_document.uri, cursor(at.position))
                .map(name_range);
            return Ok(Some(Hover {
                contents: HoverContents::Markup(MarkupContent {
                    kind: MarkupKind::Markdown,
                    value: markup,
                }),
                range,
            }));
        }
        let signature = MarkedString::LanguageString(LanguageString {
            language: protocol(shown).language_id().to_owned(),
            value: hover.signature,
        });
        if !protocol(shown).follows_jdtls() {
            return Ok(Some(Hover {
                contents: HoverContents::Scalar(signature),
                range: None,
            }));
        }
        // jdtls follows the signature with the javadoc, then says where the
        // declaration is from, apart from it.
        let mut parts = vec![signature];
        if let Some(documentation) = hover.documentation {
            parts.push(MarkedString::String(documentation));
        }
        let file = hover.found.file;
        let source = if file.library {
            // A JDK declaration says which JDK and module it is from.
            crate::feature::inlay::jdk_module(&file.uri)
                .zip(
                    snapshot
                        .libraries()
                        .and_then(|libraries| libraries.jdk_version()),
                )
                .map(|(module, version)| {
                    format!(
                        "Source: *[Java {version} (module: {module})]({})*",
                        file.uri
                    )
                })
                // A library of the project says which jar it is from.
                .or_else(|| {
                    library_jar_name(&file.uri)
                        .map(|jar| format!("Source: *[{jar}]({})*", file.uri))
                })
        } else {
            // A declaration of the workspace, the project it is in and the
            // line it is on.
            self.indexer.project_name_of(&file.uri).map(|project| {
                format!(
                    "Source: *[{project}]({}#{})*",
                    file.uri,
                    hover.found.name.start.line + 1
                )
            })
        };
        parts.extend(source.map(MarkedString::String));
        Ok(Some(Hover {
            contents: HoverContents::Array(parts),
            range: None,
        }))
    }

    pub(super) async fn goto_implementation(
        &self,
        params: request::GotoImplementationParams,
    ) -> Result<Option<request::GotoImplementationResponse>> {
        // Searches the libraries: off the request loop, so that other
        // requests are answered meanwhile.
        let indexer = Arc::clone(&self.indexer);
        blocking(move || goto_implementation_now(&indexer, params)).await
    }

    pub(super) async fn signature_help(
        &self,
        params: SignatureHelpParams,
    ) -> Result<Option<SignatureHelp>> {
        let at = params.text_document_position_params;
        let snapshot = self.indexer.snapshot();
        let Some(file) = snapshot.file(&at.text_document.uri) else {
            return Ok(None);
        };
        let Some(help) = crate::feature::signature::help_at(&snapshot, file, cursor(at.position))
        else {
            // jdtls answers no signature as an empty list, not as null.
            return Ok(protocol(file.language)
                .follows_jdtls()
                .then(|| SignatureHelp {
                    signatures: Vec::new(),
                    active_signature: None,
                    active_parameter: None,
                }));
        };
        let information = |parameters: &[String]| -> Vec<ParameterInformation> {
            parameters
                .iter()
                .map(|written| ParameterInformation {
                    label: ParameterLabel::Simple(written.clone()),
                    documentation: None,
                })
                .collect()
        };
        if !protocol(file.language).follows_jdtls() {
            // The Kotlin LSP marks each parameter by its offsets in the
            // label, and says the parameter once, on the signature.
            let mut label = format!("{}(", help.name);
            let mut offsets = Vec::new();
            for (index, parameter) in help.parameters.iter().enumerate() {
                if index > 0 {
                    label.push_str(", ");
                }
                let start = label.encode_utf16().count() as u32;
                label.push_str(parameter);
                offsets.push([start, label.encode_utf16().count() as u32]);
            }
            label.push(')');
            if let Some(returns) = &help.returns {
                label.push_str(&format!(": {returns}"));
            }
            return Ok(Some(SignatureHelp {
                signatures: vec![SignatureInformation {
                    label,
                    documentation: help.documentation.map(|value| {
                        Documentation::MarkupContent(MarkupContent {
                            kind: MarkupKind::Markdown,
                            value,
                        })
                    }),
                    parameters: Some(
                        offsets
                            .into_iter()
                            .map(|label| ParameterInformation {
                                label: ParameterLabel::LabelOffsets(label),
                                documentation: None,
                            })
                            .collect(),
                    ),
                    active_parameter: help.active.map(|at| at as u32),
                }],
                active_signature: Some(0),
                active_parameter: None,
            }));
        }
        // jdtls offers every overload, `name(String text) : void`.
        let signatures = help
            .overloads
            .iter()
            .map(|overload| {
                let returns = overload
                    .returns
                    .as_ref()
                    .map(|returns| format!(" : {returns}"))
                    .unwrap_or_default();
                SignatureInformation {
                    label: format!(
                        "{}({}){returns}",
                        overload.name,
                        overload.parameters.join(", ")
                    ),
                    documentation: None,
                    parameters: Some(information(&overload.parameters)),
                    active_parameter: None,
                }
            })
            .collect();
        Ok(Some(SignatureHelp {
            signatures,
            active_signature: Some(help.active_overload as u32),
            // jdtls marks no parameter (none typed yet, the cursor on the
            // name) as one past the last.
            active_parameter: Some(help.active.unwrap_or(help.parameters.len()) as u32),
        }))
    }
}
