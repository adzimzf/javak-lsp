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
    if !matches!(
        class.node.kind.as_str(),
        "class_declaration" | "record_declaration"
    ) {
        return None;
    }
    // A record's components are not fields to jdtls: it makes `toString()`
    // of one at once too, written `A []`.
    if class.node.kind == "record_declaration" && has_own_to_string(class.node) {
        return None;
    }
    let has_instance_fields = body_members(class.node).iter().any(|(member, _)| {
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
    // Before the field the cursor is in, or the type's first member where
    // it is in none; else after the last member (after the `{` where there
    // is none), a line under it where the type has several.
    let member = body_members(class.node)
        .into_iter()
        .map(|(member, _)| member)
        .find(|member| {
            member.kind == "field_declaration" && member.start <= at && at <= member.end
        });
    // jdtls writes it in front of a field the selection starts at, and
    // after one it starts in.
    let before = member
        .filter(|member| member.start == at)
        .map(|member| FirstMember::new(member.start, &indent));
    let in_other_member = member.is_none().then(|| before_member_after(class.node, at)).flatten();
    let before = before.or_else(|| in_other_member.map(|next| FirstMember::new(next, &indent)));
    let (at, text) = match before.or_else(|| first_member(file, &class, at)) {
        Some(first) => (first.at, first.written(&[method])),
        None => {
            let after = member
                .map(|member| member.end)
                .or_else(|| body_members(class.node).last().map(|(member, _)| member.end))
                .unwrap_or(Position {
                    line: body.start.line,
                    column: body.start.column + 1,
                });
            let several = body_members(class.node).len() > 1;
            (after, format!("{}{method}", if several { "\n" } else { "\n\n" }))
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

/// Whether a record declares `toString()` itself.
fn has_own_to_string(record: &Syn) -> bool {
    members_of(record).iter().any(|(member, named)| {
        member.kind == "method_declaration"
            && named.text == "toString"
            && parameters_of(member).is_empty()
    })
}

/// The members a type's body holds: a record's components are not among
/// them.
pub(super) fn body_members(class: &Syn) -> Vec<(&Syn, &Syn)> {
    members_of(class)
        .into_iter()
        .filter(|(member, _)| member.kind != "formal_parameter")
        .collect()
}

/// Where jdtls puts generated members for a cursor in no type (the
/// package, the imports): in front of the type's first member, written
/// with a tab per level of nesting whatever the file indents with.
pub(super) struct FirstMember {
    pub(super) at: Position,
    depth: usize,
}

impl FirstMember {
    pub(super) fn new(at: Position, indent: &str) -> Self {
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

/// Where jdtls writes generated members for a cursor in a member of
/// `class` that is not the last: in front of the member after it, at the
/// start of its javadoc where it has one.
pub(super) fn before_member_after(class: &Syn, at: Position) -> Option<Position> {
    let body = class.child("body").filter(|body| body.kind != "enum_body")?;
    let is_member = |node: &Syn| {
        !matches!(node.kind.as_str(), "{" | "}" | ";") && !node.kind.ends_with("comment")
    };
    let members: Vec<usize> = (0..body.children.len())
        .filter(|&index| is_member(&body.children[index]))
        .collect();
    let here = members
        .iter()
        .position(|&index| body.children[index].start <= at && at <= body.children[index].end)?;
    let next = *members.get(here + 1)?;
    let documented = next
        .checked_sub(1)
        .map(|previous| &body.children[previous])
        .filter(|previous| previous.kind == "block_comment" && previous.text.starts_with("/**"));
    Some(documented.unwrap_or(&body.children[next]).start)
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
