//! How the protocol names Java.

use super::LanguageProtocol;
use super::diagnostics::reported;
use crate::parser::Position;
use tower_lsp::lsp_types::Diagnostic;

pub struct Java;

impl LanguageProtocol for Java {
    fn language_id(&self) -> &'static str {
        "java"
    }

    fn follows_jdtls(&self) -> bool {
        true
    }

    /// jdtls moves a file named after a public type, whatever else it holds.
    fn moves_file_with_type(&self, _alone: bool) -> bool {
        true
    }

    /// As the Eclipse compiler (jdtls) words it: a file without a package
    /// declares `""`, reported at the start of the file, and a different
    /// package at its name. A file that declares nothing is not compiled, so
    /// nothing is said of it.
    fn package_mismatch(
        &self,
        text: &str,
        declared: Option<String>,
        expected: &str,
        declares_nothing: bool,
    ) -> Option<Diagnostic> {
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

fn package_name_offset(text: &str, name: &str) -> Option<usize> {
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
