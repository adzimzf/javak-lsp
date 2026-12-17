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
    let indent = nesting_indent(file, &class);
    let method = format!(
        "{indent}@Override\n{indent}public String toString() {{\n{indent}\treturn \"{} []\";\n{indent}}}",
        class.name.text
    );
    // Before the member the cursor is in, or the type's first where it is
    // in none; else after the last member (after the `{` where there is
    // none).
    let member = members_of(class.node)
        .into_iter()
        .map(|(member, _)| member)
        .find(|member| member.start <= at && at <= member.end);
    let before = member.map(|member| FirstMember::new(member.start, &indent));
    let (at, text) = match before.or_else(|| first_member(file, &class, at)) {
        Some(first) => (first.at, first.written(&[method])),
        None => {
            let after = members_of(class.node)
                .last()
                .map(|(member, _)| member.end)
                .unwrap_or(Position {
                    line: body.start.line,
                    column: body.start.column + 1,
                });
            (after, format!("\n\n{method}"))
        }
    };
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

/// Where jdtls puts generated members for a cursor in no type (the
/// package, the imports): in front of the type's first member, written
/// with a tab per level of nesting whatever the file indents with.
pub(super) struct FirstMember {
    pub(super) at: Position,
    depth: usize,
}

impl FirstMember {
    fn new(at: Position, indent: &str) -> Self {
        FirstMember {
            at,
            depth: indent.len(),
        }
    }

    pub(super) fn indent(&self) -> String {
        "\t".repeat(self.depth)
    }

    /// `methods` (each written with [`Self::indent`]) one blank line apart,
    /// the first on the member's own line, a blank line and the member's
    /// indentation after the last.
    pub(super) fn written(&self, methods: &[String]) -> String {
        let indent = self.indent();
        let joined = methods.join("\n\n");
        let first = joined.strip_prefix(&indent).unwrap_or(&joined);
        format!("{first}\n\n{indent}")
    }
}

/// The tabs a member of `class` is indented with: one per level of nesting.
pub(super) fn nesting_indent(file: &FileView, class: &Found<'_>) -> String {
    let depth = path_to(&file.tree, class.node.start)
        .iter()
        .filter(|node| is_type_declaration(node))
        .count()
        .max(1);
    "\t".repeat(depth)
}

/// The first member of `class` where the cursor `at` is outside it.
pub(super) fn first_member(file: &FileView, class: &Found<'_>, at: Position) -> Option<FirstMember> {
    if at >= class.node.start && at < class.node.end {
        return None;
    }
    let (first, _) = members_of(class.node).into_iter().next()?;
    let depth = path_to(&file.tree, class.node.start)
        .iter()
        .filter(|node| is_type_declaration(node))
        .count()
        .max(1);
    Some(FirstMember {
        at: first.start,
        depth,
    })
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
