//! How the protocol names Kotlin.

use super::LanguageProtocol;
use super::diagnostics::reported;
use crate::parser::Position;
use tower_lsp::lsp_types::{Diagnostic, NumberOrString};

pub struct Kotlin;

impl LanguageProtocol for Kotlin {
    fn language_id(&self) -> &'static str {
        "kotlin"
    }

    /// The Kotlin LSP answers a rename as documentChanges, versioned for the open file.
    fn renames_by_document_version(&self) -> bool {
        true
    }

    /// The Kotlin LSP sends only the part of a rename that differs from the old name.
    fn sends_smallest_rename_edits(&self) -> bool {
        true
    }

    /// The Kotlin LSP renames an override of a library's member alone and deletes its `override` modifier (Kotlin spec, Overriding).
    fn renames_override_of_library_alone(&self) -> bool {
        true
    }

    /// The Kotlin LSP sends `deprecated` on every document symbol.
    fn always_says_deprecated(&self) -> bool {
        true
    }

    /// The Kotlin LSP moves a file named after its only declaration.
    fn moves_file_with_type(&self, alone: bool) -> bool {
        alone
    }

    /// The Kotlin LSP shows a Java library class from its class file.
    fn opens_class_files_as_declared(&self) -> bool {
        true
    }

    /// The KDoc, then the header in a fenced block, as Markdown.
    fn hover_markup(&self, header: &str, documentation: Option<&str>) -> Option<String> {
        let mut text = String::new();
        if let Some(documentation) = documentation {
            text.push_str(documentation);
            text.push('\n');
        }
        text.push_str(&format!("````kotlin\n{header}\n````\n"));
        Some(text)
    }

    /// The Kotlin LSP's parser says `Expecting ')'` of a missing token, and
    /// files each syntax error under the code `SYNTAX`.
    fn syntax_problem(&self, diagnostic: &mut Diagnostic) {
        if let Some(token) = diagnostic
            .message
            .strip_prefix("missing `")
            .and_then(|rest| rest.strip_suffix('`'))
        {
            diagnostic.message = format!("Expecting '{token}'");
        }
        diagnostic.code = Some(NumberOrString::String("SYNTAX".to_owned()));
    }

    /// The Kotlin LSP lists the declaration first, then the uses.
    fn lists_declaration_first(&self) -> bool {
        true
    }

    /// Kotlin keeps its own wording, and only a missing declaration is
    /// reported.
    fn package_mismatch(
        &self,
        _text: &str,
        declared: Option<String>,
        expected: &str,
        _declares_nothing: bool,
    ) -> Option<Diagnostic> {
        declared.is_none().then(|| {
            reported(
                Position { line: 0, column: 0 },
                format!("Missing package declaration (`{expected}`)"),
            )
        })
    }
}
