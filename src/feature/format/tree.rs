use super::*;

/// The kinds of member that blank lines are put between, as Eclipse tells
/// them apart.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Member {
    Constants,
    Field,
    Initializer,
    Type,
    Method,
}

impl Member {
    pub(super) fn of(kind: &str) -> Option<Self> {
        Some(match kind {
            "field_declaration" | "constant_declaration" => Member::Field,
            "static_initializer" | "block" => Member::Initializer,
            "method_declaration"
            | "constructor_declaration"
            | "compact_constructor_declaration"
            | "annotation_type_element_declaration" => Member::Method,
            _ if TYPE_DECLARATIONS.contains(&kind) => Member::Type,
            _ => return None,
        })
    }

    /// Fields and initializers go together, as do member types; anything
    /// else goes with its own kind only.
    pub(super) fn same_chunk(self, other: Self) -> bool {
        let data = |member| matches!(member, Member::Field | Member::Initializer);
        self == other || (data(self) && data(other))
    }
}

/// The member of a type, or the top-level declaration, `node` is in.
pub(super) fn member_of(node: Node) -> Node {
    let mut current = node;
    while let Some(parent) = current.parent() {
        let kind = parent.kind();
        let among_members = matches!(
            kind,
            "class_body"
                | "interface_body"
                | "enum_body"
                | "enum_body_declarations"
                | "annotation_type_body"
                | "program"
        );
        if among_members {
            return current;
        }
        current = parent;
    }
    current
}

/// The nodes tree-sitter could not read, outermost first.
pub(super) fn collect_errors<'t>(node: Node<'t>, errors: &mut Vec<Node<'t>>) {
    if node.is_error() || node.is_missing() {
        errors.push(node);
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.has_error() {
            collect_errors(child, errors);
        }
    }
}

pub(super) fn root_of(node: Node) -> Node {
    let mut current = node;
    while let Some(parent) = current.parent() {
        current = parent;
    }
    current
}

pub(super) fn depth_of(node: Node) -> usize {
    let mut depth = 0;
    let mut current = node;
    while let Some(parent) = current.parent() {
        depth += 1;
        current = parent;
    }
    depth
}

/// The children of `node` that are code, not comments.
pub(super) fn code_children<'t>(node: Node<'t>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .filter(|child| !is_comment(*child))
        .collect()
}

pub(super) fn is_annotation(node: Node) -> bool {
    matches!(node.kind(), "annotation" | "marker_annotation")
}

/// The declaration a clause such as `throws` or `implements` belongs to.
pub(super) fn declaration_of(node: Node) -> Node {
    let mut current = node;
    while let Some(parent) = current.parent() {
        if parent.kind().ends_with("_declaration") {
            return parent;
        }
        current = parent;
    }
    node
}

/// The outermost node of a chain `continues` links each node to its parent in.
pub(super) fn top_of_chain<'t>(
    node: Node<'t>,
    continues: impl Fn(Node<'t>, Node<'t>) -> bool,
) -> Node<'t> {
    let mut current = node;
    while let Some(parent) = current.parent() {
        if !continues(parent, current) {
            break;
        }
        current = parent;
    }
    current
}

/// Binary operators a line may wrap at: not comparisons or shifts.
pub(super) fn wraps_at(operator: &str) -> bool {
    matches!(
        operator,
        "+" | "-" | "*" | "/" | "%" | "&&" | "||" | "&" | "|" | "^"
    )
}

/// Operators Eclipse wraps as one list: `a + b - c`, `a && b || c`.
pub(super) fn same_operators(left: &str, right: &str) -> bool {
    let group = |operator| match operator {
        "+" | "-" => 0,
        "*" | "/" | "%" => 1,
        "&&" | "||" => 2,
        "&" | "|" | "^" => 3,
        _ => 4,
    };
    group(left) == group(right) && group(left) != 4
}

pub(super) fn parent_kind(node: Node) -> &'static str {
    node.parent().map_or("", |parent| parent.kind())
}

/// Whether two tokens on the same line have a space between them.
pub(super) fn space_between(previous: Node, next: Node) -> bool {
    let (left, right) = (previous.kind(), next.kind());
    let (left_parent, right_parent) = (parent_kind(previous), parent_kind(next));
    let is_type_arguments = |kind: &str| matches!(kind, "type_arguments" | "type_parameters");
    let is_array = |kind: &str| {
        matches!(
            kind,
            "array_initializer" | "element_value_array_initializer"
        )
    };
    if matches!(right, ";" | "," | ")" | "]" | "." | "::" | "..." | "[") {
        return false;
    }
    if matches!(left, "(" | "[" | "." | "::" | "@") {
        return false;
    }
    if left == "{" && is_array(left_parent) {
        return right != "}";
    }
    if right == "}" && is_array(right_parent) {
        return left != "{";
    }
    if matches!(left_parent, "unary_expression" | "update_expression")
        && previous.prev_sibling().is_none()
        && !previous.is_named()
    {
        return false;
    }
    if right == "(" {
        return !matches!(left, "identifier" | "type_identifier" | "this" | "super")
            && !(left == ">" && is_type_arguments(left_parent));
    }
    if right_parent == "update_expression" && next.next_sibling().is_none() && !next.is_named() {
        return false;
    }
    if right == "<" && is_type_arguments(right_parent) {
        return !matches!(
            left,
            "identifier" | "type_identifier" | "scoped_type_identifier" | ">"
        );
    }
    if left == "<" && is_type_arguments(left_parent) {
        return false;
    }
    if right == ">" && is_type_arguments(right_parent) {
        return false;
    }
    if left == ">" && is_type_arguments(left_parent) {
        let in_call = previous
            .parent()
            .and_then(|arguments| arguments.parent())
            .is_some_and(|owner| {
                matches!(
                    owner.kind(),
                    "method_invocation" | "object_creation_expression"
                )
            });
        return !in_call || right == "{";
    }
    !(right == ":"
        && matches!(
            right_parent,
            "labeled_statement" | "switch_block_statement_group" | "switch_label"
        ))
}
