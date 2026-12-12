use super::*;

pub(super) fn is_constructor(found: &crate::feature::semantic::Found<'_>) -> bool {
    matches!(
        found.node.kind.as_str(),
        "constructor_declaration" | "compact_constructor_declaration"
    )
}

pub(super) fn lsp_position(at: Position) -> tower_lsp::lsp_types::Position {
    tower_lsp::lsp_types::Position {
        line: at.line,
        character: at.column,
    }
}

pub(super) fn cursor(at: tower_lsp::lsp_types::Position) -> Position {
    Position {
        line: at.line,
        column: at.character,
    }
}

/// Where a declaration's name is, start to end, as a location shows it.
pub(super) fn name_range(name: &crate::parser::Syn) -> Range {
    Range {
        start: lsp_position(name.start),
        end: lsp_position(name.end),
    }
}

pub(super) fn span_range((start, end): (Position, Position)) -> Range {
    Range {
        start: lsp_position(start),
        end: lsp_position(end),
    }
}
