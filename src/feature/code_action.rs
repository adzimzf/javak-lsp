//! What `textDocument/codeAction` answers for Java at a cursor, as jdtls
//! answers it to a client without its extended commands: the source
//! actions of the file and the quick assists of the place, each with the
//! edit it makes. jdtls computes every edit up front for such a client and
//! leaves out an action that would change nothing or that fails, so each
//! one here is offered only where it changes something.
//!
//! - Source actions: `Organize imports` (where the imports are not already
//!   organized), `Sort Members for 'File.java'` (where Eclipse's order —
//!   by kind, then visibility, then name — moves a member),
//!   `Change modifiers to final where possible` (JDT's clean-up rules),
//!   `Generate Getters`, `Generate Setters`, `Generate Getters and Setters`
//!   (the last where both kinds are missing), and `Generate toString()`
//!   for a class without instance fields.
//! - Quick assists: `Add Javadoc comment` in a member without one,
//!   `Add final modifier for 'x'` in a declaration that can take it,
//!   `Assign statement to new local variable` / `… new field` in a
//!   statement whose value is not void, `Convert to static import` (and
//!   `(replace all occurrences)`) on a static member named through its
//!   type, `Inline Method` where JDT's inline refactoring succeeds,
//!   `Invert conditions` on a boolean expression where a negation fits and
//!   `Invert equals` on `a.equals(b)`.
//! - What the selection covers ([`assists`]): the field assists, `final`
//!   for several declarations; statements and expressions ([`refactor`]):
//!   surround, split, extract; a method's header ([`methods`]): make
//!   static, assign parameters, inline an unused method; anonymous classes,
//!   lambdas and method references ([`functional`]); imports ([`imports`]).
//!   An action that needs its user to answer something first (`Change
//!   signature`, `Change modifier`, `Introduce Parameter...`) is offered
//!   as jdtls offers it: the client command that asks, no edit.

use tower_lsp::lsp_types::Url;

use crate::feature::highlight;
use crate::feature::semantic::{
    Bindings, FileView, Found, Snapshot, imports, is_anonymous_class, is_type_declaration,
    members_of, parameters_of, path_to, type_of_node,
};
use crate::parser::{Position, Syn};

/// One action: its title, its kind and the edits it makes.
pub struct Action {
    pub title: String,
    pub kind: &'static str,
    pub edits: Vec<(Url, Vec<Edit>)>,
    /// The refactoring a client asks its user about before it is made
    /// (`changeSignature`), sent as jdtls sends it: a command, no edit.
    pub asks: Option<&'static str>,
    /// How jdtls words the edit.
    pub form: Form,
}

/// How jdtls words an action's edit: as `changes`, or as the edit of one
/// document (`changes` empty and `documentChanges` set), the latter either
/// with the `diagnostics` field (empty, as jdtls sends it) or without.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Form {
    Changes,
    Document,
    DocumentBare,
}

/// Text to put between two places of a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub start: Position,
    pub end: Position,
    pub text: String,
}

pub const SOURCE: &str = "source";
pub const ORGANIZE_IMPORTS: &str = "source.organizeImports";
pub const SORT_MEMBERS: &str = "source.sortMembers";
pub const FINAL_MODIFIERS: &str = "source.generate.finalModifiers";
pub const GENERATE_ACCESSORS: &str = "source.generate.accessors";
pub const GENERATE_TO_STRING: &str = "source.generate.toString";
/// What jdtls files a quick assist under; some it files as refactorings.
pub const QUICK_ASSIST: &str = "quickassist";
pub const REFACTOR: &str = "refactor";
pub const INLINE: &str = "refactor.inline";
pub const ASSIGN_VARIABLE: &str = "refactor.assign.variable";
pub const ASSIGN_FIELD: &str = "refactor.assign.field";
pub const CHANGE_SIGNATURE: &str = "refactor.change.signature";

mod assists;
mod functional;
mod imports;
mod methods;
mod refactor;

mod accessors;
mod assign;
mod finals;
mod inline;
mod invert;
mod organize;
mod quick_assists;
mod sort;
mod to_string;
use accessors::{accessor_plan, generate_accessors};
use assign::{assign_to_variable, decapitalized};
use finals::{
    add_final_here, change_to_final, final_candidates, is_statement_or_member, one_per_declaration,
};
use inline::{fresh, inline_method, names_around};
use invert::{invert_conditions, invert_equals};
use organize::organize_imports;
use quick_assists::{add_javadoc, static_import};
use sort::{sort_members, sort_selected_members};
use to_string::generate_to_string;
#[cfg(test)]
mod tests;

/// The actions for the selection from `at` to `end` in `file` (an empty
/// one where they are the same).
pub fn actions(snapshot: &Snapshot, file: &FileView, at: Position, end: Position) -> Vec<Action> {
    let mut actions = Vec::new();
    // A file of a `java` package, which only the JDK may declare, is one
    // JDT has no actions for.
    let prohibited = !file.library
        && crate::feature::semantic::package_of(snapshot, file)
            .is_some_and(|package| package == "java" || package.starts_with("java."));
    if prohibited {
        return actions;
    }
    let selection = assists::Selection {
        start: at,
        end: end.max(at),
    };
    let path = path_to(&file.tree, at);
    // A selection across members is of the node around them all.
    let covering: Vec<&Syn> = if end > at {
        path.iter()
            .zip(path_to(&file.tree, end))
            .take_while(|(start, stop)| std::ptr::eq(**start, *stop))
            .map(|(node, _)| *node)
            .collect()
    } else {
        path.clone()
    };
    let javadoc = add_javadoc(snapshot, file, &covering);
    // A statement the parser had to repair (an unterminated string) is
    // one JDT's recovery leaves without assists.
    let repaired = is_repaired(file, &path);
    if !repaired {
        // jdtls lists the field first, then the variable, ahead of the rest.
        let mut assigned = assign_to_variable(snapshot, file, &path);
        assigned.reverse();
        actions.extend(assigned);
        actions.extend(static_import(snapshot, file, &path));
        actions.extend(inline_method(snapshot, file, &path));
        actions.extend(invert_conditions(snapshot, file, &path));
        actions.extend(invert_equals(snapshot, file, &path));
        // jdtls lists the conversion to a lambda first.
        let (lambdas, converted): (Vec<Action>, Vec<Action>) =
            functional::actions(snapshot, file, &selection)
                .into_iter()
                .partition(|action| action.kind == REFACTOR && action.title.starts_with("Convert to lambda"));
        actions.extend(lambdas);
        // `Change signature` follows the conversions of an anonymous class.
        let (signature, method_actions): (Vec<Action>, Vec<Action>) =
            methods::actions(snapshot, file, &selection)
                .into_iter()
                .partition(|action| action.kind == CHANGE_SIGNATURE);
        actions.extend(method_actions);
        actions.extend(assists::field_assists(snapshot, file, &selection));
        actions.extend(refactor::actions(snapshot, file, &selection));
        actions.extend(
            assists::final_in_selection(snapshot, file, &selection)
                .or_else(|| add_final_here(snapshot, file, &path, &selection)),
        );
        actions.extend(converted);
        actions.extend(signature);
        actions.extend(imports::add_import(file, &selection));
    }
    let mut source = organize_imports(snapshot, file);
    source.extend(generate_accessors(snapshot, file, at, end.max(at)));
    source.extend(generate_to_string(snapshot, file, at));
    source.extend(change_to_final(snapshot, file));
    source.extend(sort_members(file));
    // Where the source action is about the place (a type's header, the
    // fields selected, the imports), jdtls offers it as a quick assist too.
    let assisted: Vec<Action> = source
        .iter()
        .filter(|action| offered_as_assist_too(file, &path, &selection, action.kind))
        .map(|action| Action {
            title: action.title.clone(),
            kind: QUICK_ASSIST,
            edits: action.edits.clone(),
            asks: action.asks,
            form: action.form,
        })
        .collect();
    actions.extend(source);
    // jdtls lists the accessors as assists before the modifier's.
    let modifier = actions.iter().position(|action| {
        action.kind == QUICK_ASSIST
            && (action.title == "Add Access Modifier" || action.title.starts_with("Change modifier for"))
    });
    let (assisted, rest): (Vec<Action>, Vec<Action>) = assisted.into_iter().partition(|action| {
        action.title.starts_with("Generate Getter") || action.title.starts_with("Generate Setter")
    });
    match modifier {
        Some(at) => {
            actions.splice(at..at, assisted);
        }
        None => actions.extend(assisted),
    }
    actions.extend(rest);
    // jdtls lists a field's `Add final modifier` after its `Change modifier`.
    let add_final = actions
        .iter()
        .position(|action| action.title.starts_with("Add final modifier for"));
    let after_modifier = actions.iter().rposition(|action| {
        action.kind == QUICK_ASSIST && action.title.starts_with("Change modifier for")
    });
    if let (Some(from), Some(to)) = (add_final, after_modifier)
        && from < to
    {
        let moved = actions.remove(from);
        actions.insert(to, moved);
    }
    actions.extend(sort_selected_members(file, at, end.max(at)));
    // jdtls lists the javadoc's after the refactorings and the other assists,
    // ahead of the final modifiers', the accessors' and the source actions.
    if let Some(javadoc) = javadoc {
        let tail = actions.iter().position(|action| {
            action.kind.starts_with("source")
                || [
                    "Split variable declaration",
                    "Assign parameter to field",
                    "Add final modifier",
                    "Change modifiers to final",
                    "Generate Getter",
                    "Generate Setter",
                    "Change modifier for",
                    "Add Access Modifier",
                ]
                .iter()
                .any(|title| action.title.starts_with(title))
        });
        actions.insert(tail.unwrap_or(actions.len()), javadoc);
    }
    // jdtls lists the refactorings and assists, then the source actions in
    // its own order.
    actions.sort_by_key(|action| rank(action.kind));
    actions
}

/// Whether the statement or member at `path` is one the parser had to
/// repair (an unterminated string).
fn is_repaired(file: &FileView, path: &[&Syn]) -> bool {
    path.iter()
        .rev()
        .find(|node| is_statement_or_member(&node.kind) && !node.kind.ends_with("_declaration"))
        .or_else(|| {
            path.iter()
                .rev()
                .find(|node| node.kind == "local_variable_declaration")
        })
        .is_some_and(|node| node.text != file.text_between(node.start, node.end))
}

/// Where jdtls lists an action of `kind`; the sort is stable, so actions of
/// one rank keep the order they were found in.
fn rank(kind: &str) -> u8 {
    match kind {
        ORGANIZE_IMPORTS | SOURCE => 3,
        GENERATE_ACCESSORS => 4,
        GENERATE_TO_STRING => 5,
        FINAL_MODIFIERS => 6,
        SORT_MEMBERS => 7,
        _ if kind.starts_with("source") => 8,
        // The quick fixes, then the refactorings, then the assists.
        _ if kind.starts_with("quickfix") => 0,
        _ if kind.starts_with("refactor") => 1,
        _ => 2,
    }
}

/// Whether jdtls offers the source action of `kind` as a quick assist at
/// `path` too: the accessors, `toString()` and the member order on a
/// type's header, the accessors where several fields are selected, the
/// imports' order in an import.
fn offered_as_assist_too(
    file: &FileView,
    path: &[&Syn],
    selection: &assists::Selection,
    kind: &str,
) -> bool {
    // A class's header (a record's has none of these); one field's
    // accessors are that field's own assists there instead.
    let header = path
        .iter()
        .rev()
        .find(|node| is_type_declaration(node))
        .filter(|declaration| declaration.kind != "record_declaration")
        .filter(|declaration| {
            declaration
                .child("body")
                .is_none_or(|body| selection.end <= body.start)
        });
    let on_header = header.is_some();
    let fields_of_header = header.map_or(0, |declaration| {
        members_of(declaration)
            .iter()
            .filter(|(member, _)| member.kind == "field_declaration")
            .count()
    });
    let members_of_header = header.map_or(0, |declaration| members_of(declaration).len());
    let fields_selected = !selection.is_empty()
        && file
            .tree
            .walk()
            .into_iter()
            .filter(|node| {
                node.kind == "field_declaration"
                    && node.start < selection.end
                    && selection.start < node.end
            })
            .count()
            > 1;
    let in_import = path.iter().any(|node| node.kind == "import_declaration");
    match kind {
        GENERATE_ACCESSORS => (on_header && fields_of_header > 1) || fields_selected,
        GENERATE_TO_STRING => on_header,
        SORT_MEMBERS => on_header && members_of_header > 1,
        ORGANIZE_IMPORTS => in_import,
        _ => false,
    }
}

fn single(
    file: &FileView,
    title: impl Into<String>,
    kind: &'static str,
    edits: Vec<Edit>,
) -> Action {
    Action {
        title: title.into(),
        kind,
        edits: vec![(file.uri.clone(), edits)],
        asks: None,
        form: Form::Changes,
    }
}

/// An action worded as the edit of one document.
fn document(
    file: &FileView,
    title: impl Into<String>,
    kind: &'static str,
    edits: Vec<Edit>,
    form: Form,
) -> Action {
    Action {
        form,
        ..single(file, title, kind, edits)
    }
}

/// jdtls sends the edits of some actions as one: from where the first
/// starts to where the last ends, the text between them as it stands.
pub(super) fn covering(file: &FileView, edits: Vec<Edit>) -> Vec<Edit> {
    merged(file, edits, false)
}

/// jdtls sends the edits of an action that moves statements as one that
/// starts at the top of the file: everything up to the last edit's end,
/// written out.
pub(super) fn from_top(file: &FileView, edits: Vec<Edit>) -> Vec<Edit> {
    merged(file, edits, true)
}

/// The edits as one, the file read once for all their places.
fn merged(file: &FileView, mut edits: Vec<Edit>, from_top: bool) -> Vec<Edit> {
    edits.sort_by_key(|edit| edit.start);
    let (Some(first), Some(last)) = (edits.first(), edits.last()) else {
        return edits;
    };
    let top = Position { line: 0, column: 0 };
    let start = if from_top { top } else { first.start };
    let end = last.end;
    let places: Vec<Position> = std::iter::once(start)
        .chain(edits.iter().flat_map(|edit| [edit.start, edit.end]))
        .collect();
    let offsets = offsets_of(&file.text, &places);
    let mut text = String::new();
    let mut cursor = offsets[0];
    for (edit, pair) in edits.iter().zip(offsets[1..].chunks(2)) {
        text.push_str(file.text.get(cursor..pair[0].max(cursor)).unwrap_or_default());
        text.push_str(&edit.text);
        cursor = pair[1].max(cursor);
    }
    vec![Edit { start, end, text }]
}

/// The byte offsets of `places`, in the order of the file, found in one
/// pass over `text`.
fn offsets_of(text: &str, places: &[Position]) -> Vec<usize> {
    let mut offsets = Vec::with_capacity(places.len());
    let mut wanted = places.iter().peekable();
    let (mut line, mut column) = (0, 0);
    for (index, character) in text.char_indices() {
        while wanted
            .next_if(|at| at.line < line || (at.line == line && at.column <= column))
            .is_some()
        {
            offsets.push(index);
        }
        if wanted.peek().is_none() {
            break;
        }
        if character == '\n' {
            line += 1;
            column = 0;
        } else {
            column += character.len_utf16() as u32;
        }
    }
    offsets.extend(std::iter::repeat_n(text.len(), places.len() - offsets.len()));
    offsets
}

/// The tabs a member of the type around `at` is indented with: one per
/// level of nesting, as jdtls writes what it adds.
pub(super) fn member_tabs(file: &FileView, at: Position) -> String {
    let depth = path_to(&file.tree, at)
        .iter()
        .filter(|node| is_type_declaration(node) || is_anonymous_class(node))
        .count()
        .max(1);
    "\t".repeat(depth)
}

/// The edit that adds fields to the type with `body`: after its last
/// field, each on a line of its own, else in front of its first member
/// with a blank line after them (`empty` where it has no member).
pub(super) fn add_fields(
    body: &Syn,
    indent: &str,
    declarations: &[String],
    empty: Position,
) -> Edit {
    let last = body
        .children
        .iter()
        .rfind(|member| member.kind == "field_declaration");
    if let Some(last) = last {
        return Edit {
            start: last.end,
            end: last.end,
            text: declarations
                .iter()
                .map(|declaration| format!("\n{indent}{declaration}"))
                .collect(),
        };
    }
    let first = body
        .children
        .iter()
        .find(|member| member.kind.ends_with("_declaration"))
        .map_or(empty, |member| member.start);
    Edit {
        start: first,
        end: first,
        text: format!("{}\n\n{indent}", declarations.join(&format!("\n{indent}"))),
    }
}

/// The text of `file`'s line `line`.
fn line_text(file: &FileView, line: u32) -> &str {
    file.text.lines().nth(line as usize).unwrap_or_default()
}

/// The leading whitespace of a line.
fn indentation(file: &FileView, line: u32) -> String {
    line_text(file, line)
        .chars()
        .take_while(|character| character.is_whitespace())
        .collect()
}

fn line_start(line: u32) -> Position {
    Position { line, column: 0 }
}
