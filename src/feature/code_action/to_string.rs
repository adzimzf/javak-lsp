use super::*;

// -------------------------------------------------------------- toString

/// `Generate toString()` for a class without instance fields: jdtls makes
/// it at once, where a class with fields needs a prompt this client lacks.
pub(super) fn generate_to_string(
    snapshot: &Snapshot,
    file: &FileView,
    at: Position,
) -> Option<Action> {
    let class = selection_type(snapshot, file, at)?;
    if class.node.kind == "record_declaration" {
        return record_to_string(file, &class);
    }
    if class.node.kind != "class_declaration" {
        return None;
    }
    let has_instance_fields = members_of(class.node).iter().any(|(member, _)| {
        member.kind == "field_declaration"
            && !member.first("modifiers").is_some_and(|modifiers| {
                modifiers
                    .text
                    .split_whitespace()
                    .any(|word| word == "static")
            })
    });
    if has_instance_fields {
        return None;
    }
    let body = class.node.child("body")?;
    let indent = deeper(&indentation(file, class.node.start.line));
    let inner = deeper(&indent);
    let at = Position {
        line: body.end.line,
        column: body.end.column.saturating_sub(1),
    };
    let text = format!(
        "\n{indent}@Override\n{indent}public String toString() {{\n{inner}return \"{} []\";\n{indent}}}\n",
        class.name.text
    );
    Some(single(
        file,
        "Generate toString()",
        GENERATE_TO_STRING,
        vec![Edit {
            start: at,
            end: at,
            text,
        }],
    ))
}

/// A record's `toString()` with each component, as JDT writes one:
/// `"A [name=" + name + ", age=" + age + "]"`.
fn record_to_string(file: &FileView, record: &Found<'_>) -> Option<Action> {
    let body = record.node.child("body")?;
    let components: Vec<String> = parameters_of(record.node)
        .into_iter()
        .filter_map(|component| component.child("name").map(|name| name.text.clone()))
        .collect();
    let has_own = members_of(record.node).iter().any(|(member, named)| {
        member.kind == "method_declaration"
            && named.text == "toString"
            && parameters_of(member).is_empty()
    });
    if has_own {
        return None;
    }
    let indent = deeper(&indentation(file, record.node.start.line));
    let inner = deeper(&indent);
    let fields: Vec<String> = components
        .iter()
        .enumerate()
        .map(|(index, name)| {
            format!(
                "{}{name}=\" + {name} + \"",
                if index == 0 { "" } else { ", " }
            )
        })
        .collect();
    let at = Position {
        line: body.end.line,
        column: body.end.column.saturating_sub(1),
    };
    let text = format!(
        "\n{indent}@Override\n{indent}public String toString() {{\n{inner}return \"{} [{}]\";\n{indent}}}\n",
        record.name.text,
        fields.join("")
    );
    Some(single(
        file,
        "Generate toString()",
        GENERATE_TO_STRING,
        vec![Edit {
            start: at,
            end: at,
            text,
        }],
    ))
}

/// The type jdtls generates code into: the innermost one around the
/// cursor, else the file's first.
pub(super) fn selection_type<'a>(
    snapshot: &'a Snapshot,
    file: &'a FileView,
    at: Position,
) -> Option<Found<'a>> {
    snapshot.enclosing(file, at).or_else(|| {
        let first = file
            .tree
            .children
            .iter()
            .find(|node| is_type_declaration(node))?;
        Some(Found {
            file,
            node: first,
            name: first.child("name")?,
            bindings: Bindings::new(),
        })
    })
}

pub(super) fn capitalized(name: &str) -> String {
    let mut characters = name.chars();
    characters
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + characters.as_str())
        .unwrap_or_default()
}
