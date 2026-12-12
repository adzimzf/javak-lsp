use super::*;

pub(super) fn diagnostics(indexer: &Indexer, tags: bool, uri: &Url) -> Vec<Diagnostic> {
    let Some(text) = indexer.text(uri) else {
        return Vec::new();
    };
    let language = indexer.language(uri).unwrap_or(Language::Java);
    let syntax = indexer.syntax(language);
    let mut diagnostics = Vec::new();
    if let Some(expected) = indexer.package_of_path(uri) {
        diagnostics.extend(package_mismatch(
            language,
            &text,
            syntax.package(&text),
            &expected,
            syntax.outline(&text).is_empty(),
        ));
    }
    let mut findings = syntax.syntax_errors(&text);
    let snapshot = indexer.snapshot().at_java_level(indexer.java_level_of(uri));
    let mut reports = Vec::new();
    if let Some(file) = snapshot.file(uri) {
        if let Some(level) = indexer.java_level_of(uri) {
            findings.extend(syntax.above_java_level(&file.tree, level));
        }
        let on_source_root = indexer.on_source_root(uri);
        // Off a source root jdtls reports no problem of what a call takes.
        if on_source_root {
            findings.extend(snapshot.inapplicable_calls(file));
        }
        let mut rules = if on_source_root {
            snapshot.rule_reports(file)
        } else {
            Vec::new()
        };
        if on_source_root {
            rules.extend(snapshot.type_reports(file));
        }
        let rule_errors = rules
            .iter()
            .any(|report| report.level == compiler::Level::Error);
        // So far `diagnostics` holds the package mismatch alone.
        let elsewhere = compiler::Errors {
            any: !findings.is_empty() || !diagnostics.is_empty() || rule_errors,
            wrong_package: !diagnostics.is_empty(),
        };
        reports = compiler::reports(file, on_source_root, elsewhere, &|package| {
            snapshot.wildcard_package_types(file, package)
        });
        reports.extend(rules);
        // An import that cannot be resolved is not also unused.
        let unresolved: Vec<Position> = reports
            .iter()
            .filter(|report| {
                report.finding.message.starts_with("The import ")
                    && report.finding.message.ends_with(" cannot be resolved")
            })
            .map(|report| report.finding.at)
            .collect();
        reports.retain(|report| {
            !(report.finding.message.ends_with(" is never used")
                && unresolved.contains(&report.finding.at))
        });
        let errors: Vec<Position> = findings
            .iter()
            .map(|finding| finding.at)
            .chain(
                reports
                    .iter()
                    .filter(|report| report.level == compiler::Level::Error)
                    .map(|report| report.finding.at),
            )
            .collect();
        crate::feature::semantic::rules::quiet_unused_beside_errors(file, &mut reports, &errors);
        // Eclipse weighs `@SuppressWarnings` only in a file without errors.
        let has_errors = !findings.is_empty()
            || reports
                .iter()
                .any(|report| report.level == compiler::Level::Error);
        if has_errors {
            reports.retain(|report| {
                !report
                    .finding
                    .message
                    .starts_with("At least one of the problems in category")
            });
        }
    }
    findings.sort_by_key(|finding| finding.at);
    if language == Language::Java && !snapshot.file(uri).is_some_and(|file| file.library) {
        diagnostics.splice(0..0, not_on_classpath(indexer, uri, &text));
    }
    diagnostics.extend(findings.into_iter().map(|finding| {
        let end = finding.end;
        let mut diagnostic = reported(finding.at, finding.message);
        if let Some(end) = end {
            diagnostic.range.end = lsp_position(end);
        }
        diagnostic
    }));
    diagnostics.extend(
        reports
            .into_iter()
            .map(|report| reported_by_compiler(report, tags)),
    );
    // Each with the number Eclipse files it under, as jdtls sends it.
    if language == Language::Java {
        // Eclipse names the version a deprecation is since only from Java 9
        // on, where `@Deprecated` has one.
        // Deprecations carry the version they are since only from Java 9
        // on, and an import of a deprecated type is reported only below.
        if diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("deprecated"))
        {
            let old = indexer
                .compiler_level_of(uri)
                .is_some_and(|level| level < 9);
            let lines: Vec<&str> = text.lines().collect();
            diagnostics.retain(|diagnostic| {
                old || !(diagnostic.message.starts_with("The type ")
                    && diagnostic.message.contains("deprecated")
                    && lines
                        .get(diagnostic.range.start.line as usize)
                        .is_some_and(|line| line.trim_start().starts_with("import ")))
            });
            if old {
                for diagnostic in &mut diagnostics {
                    if (diagnostic.message.starts_with("The constructor ")
                        || diagnostic.message.starts_with("The type "))
                        && let Some(at) = diagnostic.message.find(" is deprecated since version ")
                    {
                        diagnostic.message.truncate(at + " is deprecated".len());
                    }
                }
            }
        }
        for diagnostic in &mut diagnostics {
            diagnostic.code = compiler::problem_id(&diagnostic.message)
                .map(|id| NumberOrString::String(id.to_string()));
            diagnostic.source = Some("Java".to_string());
            // jdtls hands a blank final field's name on for its quick fixes.
            if let Some(field) = diagnostic
                .message
                .strip_prefix("The blank final field ")
                .and_then(|rest| rest.strip_suffix(" may not have been initialized"))
            {
                diagnostic.data = Some(serde_json::json!({ "arguments": [field] }));
            }
        }
        // The same problem found by two rules is one problem.
        let mut seen = std::collections::HashSet::new();
        diagnostics.retain(|diagnostic| {
            seen.insert((
                diagnostic.range.start.line,
                diagnostic.range.start.character,
                diagnostic.range.end.line,
                diagnostic.range.end.character,
                diagnostic.message.clone(),
            ))
        });
    }
    diagnostics
}

/// What jdtls says first of a Java file that no source root of the
/// workspace holds: it reads only the syntax of such a file, and says so on
/// the file's first character. A file of no project of the workspace is in
/// jdtls's default project.
pub(super) fn not_on_classpath(indexer: &Indexer, uri: &Url, text: &str) -> Option<Diagnostic> {
    let project = indexer.off_classpath(uri)?;
    let name = uri
        .to_file_path()
        .ok()?
        .file_name()?
        .to_string_lossy()
        .into_owned();
    let message = match project {
        Some(project) => format!(
            "{name} is not on the classpath of project {project}, only syntax errors are reported"
        ),
        None => format!("{name} is a non-project file, only syntax errors are reported"),
    };
    // From the first character to the second, which is on the next line
    // when the first is a line break.
    let end = if text.starts_with('\n') {
        Position { line: 1, column: 0 }
    } else {
        Position {
            line: 0,
            column: u32::from(!text.is_empty()),
        }
    };
    Some(reported_by_compiler(
        compiler::Report {
            finding: Finding {
                at: Position { line: 0, column: 0 },
                end: Some(end),
                message,
            },
            level: compiler::Level::Warning,
            unnecessary: false,
        },
        false,
    ))
}

/// What is said of a file whose package is not the one its folder names.
///
/// Java says it as the Eclipse compiler (jdtls) does: a file without a
/// package declares `""`, reported at the start of the file, and a
/// different package at its name. A file that declares nothing is not
/// compiled, so nothing is said of it. Kotlin keeps its own wording, and
/// only a missing declaration is reported there.
pub(super) fn package_mismatch(
    language: Language,
    text: &str,
    declared: Option<String>,
    expected: &str,
    declares_nothing: bool,
) -> Option<Diagnostic> {
    match language {
        Language::Kotlin => declared.is_none().then(|| {
            reported(
                Position { line: 0, column: 0 },
                format!("Missing package declaration (`{expected}`)"),
            )
        }),
        Language::Java => {
            let declared_name = declared.unwrap_or_default();
            if declared_name == expected || (declared_name.is_empty() && declares_nothing) {
                return None;
            }
            let at = package_name_offset(text, &declared_name)
                .map_or(Position { line: 0, column: 0 }, |offset| {
                    crate::parser::position_of(text, offset)
                });
            let mut diagnostic = reported(
                at,
                format!(
                    "The declared package \"{declared_name}\" does not match the expected package \"{expected}\""
                ),
            );
            // On the name declared, or on the file's first character.
            diagnostic.range.end.character += declared_name.encode_utf16().count().max(1) as u32;
            Some(diagnostic)
        }
    }
}

/// Where the name of the package declaration starts.
pub(super) fn package_name_offset(text: &str, name: &str) -> Option<usize> {
    if name.is_empty() {
        return None;
    }
    let mut from = 0;
    while let Some(found) = text[from..].find("package") {
        let keyword = from + found;
        let after = keyword + "package".len();
        let rest = &text[after..];
        let gap = rest.len() - rest.trim_start().len();
        if gap > 0 && rest.trim_start().starts_with(name) {
            return Some(after + gap);
        }
        from = after;
    }
    None
}

pub(super) fn reported(at: Position, message: String) -> Diagnostic {
    let start = lsp_position(at);
    Diagnostic {
        range: Range { start, end: start },
        severity: Some(DiagnosticSeverity::ERROR),
        message,
        ..Diagnostic::default()
    }
}

pub(super) fn reported_by_compiler(report: compiler::Report, tags: bool) -> Diagnostic {
    let severity = match report.level {
        compiler::Level::Error => DiagnosticSeverity::ERROR,
        compiler::Level::Warning => DiagnosticSeverity::WARNING,
        compiler::Level::Information => DiagnosticSeverity::INFORMATION,
    };
    let end = report.finding.end;
    let mut diagnostic = Diagnostic {
        severity: Some(severity),
        tags: (tags && report.unnecessary).then(|| vec![DiagnosticTag::UNNECESSARY]),
        ..reported(report.finding.at, report.finding.message)
    };
    if let Some(end) = end {
        diagnostic.range.end = lsp_position(end);
    }
    diagnostic
}

impl Backend {
    pub(super) async fn diagnostic(
        &self,
        params: DocumentDiagnosticParams,
    ) -> Result<DocumentDiagnosticReportResult> {
        let items = self.diagnostics(&params.text_document.uri);
        Ok(DocumentDiagnosticReportResult::Report(
            DocumentDiagnosticReport::Full(RelatedFullDocumentDiagnosticReport {
                related_documents: None,
                full_document_diagnostic_report: FullDocumentDiagnosticReport {
                    result_id: None,
                    items,
                },
            }),
        ))
    }
}
