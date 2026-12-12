//! How the protocol names Kotlin.

use super::LanguageProtocol;
use super::diagnostics::reported;
use crate::parser::Position;
use tower_lsp::lsp_types::Diagnostic;

pub struct Kotlin;

impl LanguageProtocol for Kotlin {
    fn language_id(&self) -> &'static str {
        "kotlin"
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
