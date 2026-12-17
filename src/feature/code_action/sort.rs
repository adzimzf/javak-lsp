use super::*;

// ------------------------------------------------------------ sort members

/// The members of each type in Eclipse's default order: types, static
/// fields, static initializers, static methods, fields, initializers,
/// constructors, methods — fields, enum constants and initializers kept
/// in their order, the rest by name.
pub(super) fn sort_members(file: &FileView) -> Option<Action> {
    let title = format!(
        "Sort Members for '{}'",
        file.uri.path().rsplit('/').next().unwrap_or_default()
    );
    // The file's own types are sorted too.
    let edits = sort_edits(file, &file.tree);
    (!edits.is_empty()).then(|| single(file, title, SORT_MEMBERS, edits))
}

/// The edits that sort the members of `node` and of the types in it. Where a
/// type is sorted inside a member that moves, the member moves sorted, as
/// one edit, so no two edits overlap.
fn sort_edits(file: &FileView, node: &Syn) -> Vec<Edit> {
    let mut inner: Vec<Edit> = node
        .children
        .iter()
        .flat_map(|child| sort_edits(file, child))
        .collect();
    let sortable = matches!(
        node.kind.as_str(),
        "program"
            | "class_body"
            | "interface_body"
            | "enum_body_declarations"
            | "annotation_type_body"
    );
    if !sortable {
        return inner;
    }
    let Some(edit) = sorted_body(file, node, None, &inner) else {
        return inner;
    };
    inner.retain(|other| other.start < edit.start || edit.end < other.end);
    inner.push(edit);
    inner
}

/// `Sort Selected Members`: the members a selection spans, sorted among
/// themselves, where there are two or more and their order changes.
pub(super) fn sort_selected_members(
    file: &FileView,
    start: Position,
    end: Position,
) -> Option<Action> {
    if start >= end {
        return None;
    }
    let path = path_to(&file.tree, start);
    let body = path.iter().rev().find(|node| {
        matches!(
            node.kind.as_str(),
            "class_body" | "interface_body" | "enum_body_declarations" | "annotation_type_body"
        ) && node.start < start
            && end < node.end
    })?;
    let touched = body
        .children
        .iter()
        .filter(|child| {
            !matches!(child.kind.as_str(), "{" | "}" | ";" | ",")
                && !child.kind.ends_with("comment")
        })
        .filter(|child| child.start < end && start < child.end)
        .count();
    if touched < 2 {
        return None;
    }
    let edit = sorted_body(file, body, Some((start, end)), &[])?;
    Some(single(
        file,
        "Sort Selected Members",
        QUICK_ASSIST,
        vec![edit],
    ))
}

/// The members of `body` sorted, or only those `only` overlaps.
fn sorted_body(
    file: &FileView,
    body: &Syn,
    only: Option<(Position, Position)>,
    inner: &[Edit],
) -> Option<Edit> {
    // An interface's fields are static without saying so.
    let in_interface = matches!(
        body.kind.as_str(),
        "interface_body" | "annotation_type_body"
    );
    // Each member with the comments that lead it, as one chunk.
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut pending_start: Option<Position> = None;
    let mut index = 0;
    for child in &body.children {
        if matches!(
            child.kind.as_str(),
            "{" | "}"
                | ";"
                | ","
                | "package_declaration"
                | "import_declaration"
                | "module_declaration"
        ) {
            pending_start = None;
            continue;
        }
        if only.is_some_and(|(start, end)| !(child.start < end && start < child.end)) {
            pending_start = None;
            continue;
        }
        if matches!(child.kind.as_str(), "line_comment" | "block_comment") {
            // A comment on the line a member ends on is the member's.
            if pending_start.is_none()
                && let Some(previous) = chunks
                    .last_mut()
                    .filter(|previous| previous.end.line == child.start.line)
            {
                previous.end = child.end;
                continue;
            }
            pending_start.get_or_insert(child.start);
            continue;
        }
        let start = pending_start.take().unwrap_or(child.start);
        let modifiers = child
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        let is_static = modifiers.split_whitespace().any(|word| word == "static");
        // Eclipse's default order: types, static fields and initializers,
        // static methods, fields and initializers, constructors, methods.
        // Fields and initializers keep their order among themselves.
        let category = match child.kind.as_str() {
            kind if is_type_declaration(child) || kind == "annotation_type_declaration" => 0,
            "field_declaration" | "constant_declaration" | "static_initializer"
                if is_static || in_interface || child.kind != "field_declaration" =>
            {
                1
            }
            "method_declaration" if is_static => 3,
            "field_declaration" | "block" => 4,
            "constructor_declaration" | "compact_constructor_declaration" => 6,
            "method_declaration" | "annotation_type_element_declaration" => 7,
            _ => return None,
        };
        let sorts_by_name = !matches!(category, 1 | 4);
        let name = if sorts_by_name {
            child
                .child("name")
                .map(|named| named.text.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let parameters = if sorts_by_name {
            parameters_of(child)
                .iter()
                .map(|parameter| {
                    parameter
                        .child("type")
                        .map(|written| written.text.split_whitespace().collect::<String>())
                        .unwrap_or_default()
                })
                .collect()
        } else {
            Vec::new()
        };
        // jdtls sorts by visibility within a category: public, protected,
        // package, private. An interface's members are public unless
        // private.
        let says = |word: &str| modifiers.split_whitespace().any(|written| written == word);
        let visibility = if says("public") || (in_interface && !says("private")) {
            0
        } else if says("protected") {
            1
        } else if says("private") {
            3
        } else {
            2
        };
        chunks.push(Chunk {
            category,
            visibility: if sorts_by_name { visibility } else { 0 },
            name,
            parameters,
            index,
            start,
            end: child.end,
        });
        index += 1;
    }
    if chunks.len() < 2 {
        return None;
    }
    let mut sorted = chunks.clone();
    sorted.sort_by(|left, right| {
        left.category
            .cmp(&right.category)
            .then_with(|| left.visibility.cmp(&right.visibility))
            .then_with(|| collated(&left.name, &right.name))
            .then_with(|| {
                left.parameters
                    .iter()
                    .zip(&right.parameters)
                    .map(|(left, right)| collated(left, right))
                    .find(|order| order.is_ne())
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .then_with(|| left.parameters.len().cmp(&right.parameters.len()))
            .then_with(|| left.index.cmp(&right.index))
    });
    if sorted
        .iter()
        .map(|chunk| chunk.index)
        .eq(chunks.iter().map(|chunk| chunk.index))
    {
        return None;
    }
    let first = chunks.first()?.start;
    let last = chunks.last()?.end;
    // The gaps between chunks stay where they are; the chunks move.
    let mut text = String::new();
    for (position, chunk) in sorted.iter().enumerate() {
        if position > 0 {
            let previous = &chunks[position - 1];
            text.push_str(&file.text_between(previous.end, chunks[position].start));
        }
        text.push_str(&sorted_text(file, chunk, inner));
    }
    Some(Edit {
        start: first,
        end: last,
        text,
    })
}

/// The text of a member with the edits of the types inside it made.
fn sorted_text(file: &FileView, chunk: &Chunk, inner: &[Edit]) -> String {
    let mut within: Vec<&Edit> = inner
        .iter()
        .filter(|edit| chunk.start <= edit.start && edit.end <= chunk.end)
        .collect();
    within.sort_by_key(|edit| edit.start);
    let mut text = String::new();
    let mut cursor = chunk.start;
    for edit in within {
        text.push_str(&file.text_between(cursor, edit.start));
        text.push_str(&edit.text);
        cursor = edit.end;
    }
    text.push_str(&file.text_between(cursor, chunk.end));
    text
}

/// A member of a type body and where it sorts.
#[derive(Clone)]
struct Chunk {
    category: u8,
    pub(super) visibility: u8,
    pub(super) name: String,
    pub(super) parameters: Vec<String>,
    pub(super) index: usize,
    pub(super) start: Position,
    pub(super) end: Position,
}

/// Two names in the order a `java.text.Collator` puts them: letters
/// alike whatever their case, punctuation before digits before letters,
/// and only then a lowercase letter before its uppercase one.
fn collated(left: &str, right: &str) -> std::cmp::Ordering {
    let primary = |character: char| -> (u8, char) {
        if character.is_alphabetic() {
            (2, character.to_lowercase().next().unwrap_or(character))
        } else if character.is_ascii_digit() {
            (1, character)
        } else {
            (0, character)
        }
    };
    left.chars()
        .map(primary)
        .cmp(right.chars().map(primary))
        .then_with(|| {
            left.chars()
                .zip(right.chars())
                .find(|(left, right)| left != right)
                .map_or(std::cmp::Ordering::Equal, |(left, right)| {
                    right.is_lowercase().cmp(&left.is_lowercase())
                })
        })
}
