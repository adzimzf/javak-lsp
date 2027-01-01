//! Kotlin formatting as kotlin-lsp formats: IntelliJ's Kotlin official
//! style.
//!
//! Only whitespace changes: no token changes, and a line break is added
//! only where it cannot end a statement. Laid out:
//!
//! - **Indentation**: a statement, a member and a closing brace are one
//!   indent size (from `.editorconfig`, 4 spaces by default) past the line
//!   of their `{`. A continuation line moves as far as the first line of its
//!   statement does.
//! - **Blank lines**: at most two in a row; one after the package and the
//!   last import, and one after a declaration with a `{ }` body.
//! - **Breaks**: a one-line `{ }` body of a class, function or `if` gets
//!   its own lines. A lambda is never broken.
//! - **Spaces** where the style decides them; other gaps stay as they are.
//!
//! A file with a syntax error is left as it is.

use tree_sitter::Node;

use crate::feature::format::{Edit, Lines};
use crate::parser::kotlin::GRAMMAR;

/// The most blank lines in a row that are kept.
const MAX_BLANK_LINES: usize = 2;

/// Nodes taken whole: their insides are not code.
const ATOMIC: &[&str] = &[
    "string_literal",
    "multiline_string_literal",
    "character_literal",
    "line_comment",
    "block_comment",
];

/// Nodes whose children are statements or members.
const CONTAINERS: &[&str] = &[
    "source_file",
    "class_body",
    "enum_class_body",
    "block",
    "lambda_literal",
    "when_expression",
];

/// The edits that format `text`. `max_columns` is the longest line, in
/// characters, that keeps a function's expression body on its `=` line.
/// `indent` is the spaces of one indentation level.
pub fn format(text: &str, max_columns: usize, indent: usize) -> Vec<Edit> {
    let Some(tree) = GRAMMAR.parse(text) else {
        return Vec::new();
    };
    let root = tree.root_node();
    if root.has_error() && !only_missing_member_separators(root) {
        return Vec::new();
    }
    let mut tokens = Vec::new();
    collect_tokens(root, &mut tokens);
    let mut layout = Layout {
        text,
        indents: Vec::new(),
        changes: Vec::new(),
        max_columns,
        indent,
    };
    let mut end = 0;
    for token in tokens.iter().copied() {
        let gap = &text[end..token.start_byte()];
        match gap.rfind('\n') {
            Some(at) => {
                layout.blank_lines(token, end, end + at + 1);
                layout.indent(token, end + at + 1);
            }
            None if end == 0 => layout.indents.push((0, gap.len(), gap.len())),
            None => layout.space(end, token),
        }
        end = token.end_byte();
    }
    // The line width is checked after the spacing above, so it runs last.
    for token in tokens.iter().copied() {
        layout.break_expression_body(token);
    }
    let lines = Lines::of(text);
    // The changes are made out of order (the line width pass runs last), so
    // they are sorted; a line break at a line start comes before its indent.
    layout.changes.sort_by_key(|(start, end, _)| (*start, *end));
    layout
        .changes
        .into_iter()
        .map(|(start, end, text)| Edit {
            start: lines.position(start),
            end: lines.position(end),
            text,
        })
        .collect()
}

/// Whether every error in the tree is a missing class member separator right
/// before a `}`. tree-sitter-kotlin-ng reports one for `class A{val x=0}`,
/// where no line break ends the member. Any other error fails the check.
fn only_missing_member_separators(node: Node) -> bool {
    if node.is_missing() {
        return node.kind() == "_class_member_semi"
            && node.next_sibling().is_some_and(|next| next.kind() == "}");
    }
    if node.is_error() {
        return false;
    }
    if !node.has_error() {
        return true;
    }
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .all(only_missing_member_separators)
}

fn collect_tokens<'t>(node: Node<'t>, tokens: &mut Vec<Node<'t>>) {
    if node.child_count() == 0 || ATOMIC.contains(&node.kind()) {
        if node.end_byte() > node.start_byte() {
            tokens.push(node);
        }
        return;
    }
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        collect_tokens(child, tokens);
    }
}

struct Layout<'a> {
    text: &'a str,
    /// Each line a token starts: where it starts, and its indentation before
    /// and after formatting.
    indents: Vec<(usize, usize, usize)>,
    changes: Vec<(usize, usize, String)>,
    /// The longest line that keeps an expression body.
    max_columns: usize,
    /// The spaces of one indentation level.
    indent: usize,
}

impl Layout<'_> {
    /// The indentation, before and after, of the line `offset` is on. A line
    /// inside a string or a comment counts as the one that opens it.
    fn line_of(&self, offset: usize) -> (usize, usize) {
        let at = self.indents.partition_point(|line| line.0 <= offset);
        at.checked_sub(1)
            .map_or((0, 0), |at| (self.indents[at].1, self.indents[at].2))
    }

    /// Lays out the blank lines before `token`, which starts the line at
    /// `line`. The gap from `from` holds the line breaks before it. At most
    /// `MAX_BLANK_LINES` are kept, and one is added where a rule asks for it.
    fn blank_lines(&mut self, token: Node, from: usize, line: usize) {
        let breaks: Vec<usize> = self.text[from..line]
            .match_indices('\n')
            .map(|(at, _)| from + at)
            .collect();
        let have = breaks.len() - 1;
        let keep = have.min(MAX_BLANK_LINES).max(self.blank_wanted(token));
        if keep > have {
            self.changes.push((line, line, "\n".repeat(keep - have)));
        } else if keep < have {
            // Remove the last blank lines: from the line break that ends the
            // kept ones, up to the line `token` starts on.
            let first = breaks[breaks.len() - 1 - (have - keep)] + 1;
            self.changes.push((first, line, String::new()));
        }
    }

    /// The blank lines wanted before `token`, which starts a line: one after
    /// the package and after the last import, one after a declaration that
    /// has a `{ }` body, one between two `when` entries when the first spans
    /// lines, and one after a multi-line function before a declaration. No
    /// other rule asks for one.
    fn blank_wanted(&self, token: Node) -> usize {
        let Some((_, item)) = item_of(token) else {
            return 0;
        };
        if item.start_byte() != token.start_byte() || is_comment(item) || item.kind() == "}" {
            return 0;
        }
        let Some(previous) = item.prev_named_sibling() else {
            return 0;
        };
        if is_comment(previous) {
            return 0;
        }
        match previous.kind() {
            "package_header" => 1,
            "import" => usize::from(item.kind() != "import"),
            // A comment may sit inside the entry before it (the grammar nests
            // it there), so the check looks at the last token of the entry.
            "when_entry" => usize::from(
                item.kind() == "when_entry"
                    && !ends_in_comment(previous)
                    && self.spans_lines(previous.start_byte(), previous.end_byte()),
            ),
            "function_declaration" => usize::from(
                has_body(previous)
                    || (is_declaration(item)
                        && self.spans_lines(after_modifiers(previous), previous.end_byte())),
            ),
            _ => usize::from(has_body(previous)),
        }
    }

    /// Whether the source of `start..end` spans lines, once the changes made
    /// so far are applied: a line break in its trimmed source, or a change in
    /// it that adds one. A change at `start` is before the node, not in it.
    fn spans_lines(&self, start: usize, end: usize) -> bool {
        self.text[start..end].trim().contains('\n')
            || self
                .changes
                .iter()
                .any(|(from, to, text)| *from > start && *to <= end && text.contains('\n'))
    }

    /// Lays out the indentation of the line `token` starts.
    fn indent(&mut self, token: Node, line: usize) {
        let old = &self.text[line..token.start_byte()];
        let width = old
            .chars()
            .map(|c| if c == '\t' { self.indent } else { 1 })
            .sum();
        let comment = token.kind() == "block_comment" && self.source(token).contains('\n');
        // The style keeps a comment in the first column there. The other
        // lines of a block comment cannot move with its first.
        let kept = comment || (width == 0 && token.kind() == "line_comment");
        let new = if kept {
            width
        } else {
            self.wanted(token, width)
        };
        self.indents.push((line, width, new));
        if new != width {
            self.replace(line, old, &" ".repeat(new));
        }
    }

    fn wanted(&self, token: Node, width: usize) -> usize {
        if token.kind() == "}"
            && let Some(parent) = token.parent()
            && let Some(anchor) = anchor(parent)
        {
            return self.line_of(anchor).1;
        }
        match item_of(token) {
            Some((parent, node)) => {
                if node.start_byte() < token.start_byte() {
                    // A continuation line moves with its statement.
                    let (old, new) = self.line_of(node.start_byte());
                    return (width + new).saturating_sub(old);
                }
                match anchor(parent) {
                    Some(anchor) => self.line_of(anchor).1 + self.indent,
                    None if parent.kind() == "source_file" => 0,
                    None => width,
                }
            }
            None => width,
        }
    }

    /// Lays out the space before `token`, on the line of the one before.
    fn space(&mut self, from: usize, token: Node) {
        let Some(previous) = previous_leaf(token) else {
            return;
        };
        if self.break_body(from, previous, token) {
            return;
        }
        let Some(space) = space_between(previous, token) else {
            return;
        };
        let old = &self.text[from..token.start_byte()];
        let new = if space { " " } else { "" };
        if old != new {
            self.replace(from, old, new);
        }
    }

    /// Breaks a one-line body: the `{` of a class, function or `if` body
    /// goes onto its own line when a statement follows it on its line, and
    /// its `}` when a statement precedes it. The body's lines are indented
    /// one level past its owner. Returns whether the gap was broken.
    fn break_body(&mut self, from: usize, previous: Node, token: Node) -> bool {
        if is_comment(previous) || is_comment(token) {
            return false;
        }
        let indent = if previous.kind() == "{" && token.kind() != "}" && body_brace(previous) {
            self.body_indent(previous.parent()) + self.indent
        } else if token.kind() == "}" && previous.kind() != "{" && body_brace(token) {
            self.body_indent(token.parent())
        } else {
            return false;
        };
        let old = &self.text[from..token.start_byte()];
        let new = format!("\n{}", " ".repeat(indent));
        self.replace(from, old, &new);
        self.indents.push((from, 0, indent));
        true
    }

    /// Breaks a function with an expression body after its `=` when the line
    /// of the `=` is longer than `MAX_COLUMNS` once the spacing is fixed. The
    /// body goes on its own line, one indent size past the line of the declaration.
    fn break_expression_body(&mut self, token: Node) {
        if token.kind() != "=" {
            return;
        }
        let text = self.text;
        let (Some(body), Some(expression)) = (token.parent(), token.next_sibling()) else {
            return;
        };
        let Some(declaration) = body.parent() else {
            return;
        };
        if body.kind() != "function_body" || declaration.kind() != "function_declaration" {
            return;
        }
        let (from, to) = (token.end_byte(), expression.start_byte());
        let gap = &text[from..to];
        // A comment or a line break in the gap keeps the body where it is.
        if !gap.chars().all(|c| c == ' ' || c == '\t') {
            return;
        }
        let at = token.start_byte();
        let line_start = text[..at].rfind('\n').map_or(0, |at| at + 1);
        let line_end = text[at..].find('\n').map_or(text.len(), |end| at + end);
        if self.spaced_width(line_start, line_end) <= self.max_columns {
            return;
        }
        let indent = self.line_of(declaration.start_byte()).1 + self.indent;
        self.changes
            .retain(|(start, end, _)| *start < from || *end > to);
        if gap == " " {
            // The space stays: it is the first of the indentation.
            self.changes.push((from, from, "\n".to_owned()));
            self.changes.push((to, to, " ".repeat(indent - 1)));
        } else {
            self.replace(from, gap, &format!("\n{}", " ".repeat(indent)));
        }
        self.blank_after_wrap(declaration);
    }

    /// After a wrap, the declaration that follows on its own line gets one
    /// blank line, when it has none. The wrapped declaration now spans lines
    /// (`blank_wanted` sees only the source, so it could not add this).
    fn blank_after_wrap(&mut self, declaration: Node) {
        let Some(next) = declaration.next_named_sibling() else {
            return;
        };
        if !is_declaration(next) {
            return;
        }
        let start = next.start_byte();
        let gap = &self.text[declaration.end_byte()..start];
        let line = self.text[..start].rfind('\n').map_or(0, |at| at + 1);
        let starts_line = self.text[line..start]
            .chars()
            .all(|c| c == ' ' || c == '\t');
        // Exactly one line break in the gap: the next item starts a line with
        // no blank line before it.
        if !starts_line || gap.matches('\n').count() != 1 {
            return;
        }
        self.changes.push((line, line, "\n".to_owned()));
    }

    /// The width in characters of the line `start..end` once the changes
    /// made so far are applied. A line break inserted inside the line starts
    /// a new line, so only the text after it counts.
    fn spaced_width(&self, start: usize, end: usize) -> usize {
        let mut changes: Vec<&(usize, usize, String)> = self
            .changes
            .iter()
            .filter(|(from, to, _)| *from >= start && *to <= end)
            .collect();
        changes.sort_by_key(|(from, _, _)| *from);
        let mut line = String::new();
        let mut at = start;
        for (from, to, text) in changes {
            if *from < at {
                continue;
            }
            line.push_str(&self.text[at..*from]);
            match text.rfind('\n') {
                Some(last) => {
                    line.clear();
                    line.push_str(&text[last + 1..]);
                }
                None => line.push_str(text),
            }
            at = *to;
        }
        line.push_str(&self.text[at..end]);
        line.chars().count()
    }

    /// The indentation of the line a body's owner starts on.
    fn body_indent(&self, body: Option<Node>) -> usize {
        body.and_then(anchor)
            .map_or(0, |offset| self.line_of(offset).1)
    }

    /// The change from `old`, which starts at `from`, to `new`, keeping what
    /// they start with.
    fn replace(&mut self, from: usize, old: &str, new: &str) {
        let same = old
            .bytes()
            .zip(new.bytes())
            .take_while(|(a, b)| a == b)
            .count();
        self.changes
            .push((from + same, from + old.len(), new[same..].to_owned()));
    }

    fn source(&self, node: Node) -> &str {
        &self.text[node.start_byte()..node.end_byte()]
    }
}

fn opening_brace(node: Node) -> Option<Node> {
    let mut cursor = node.walk();
    node.children(&mut cursor).find(|child| child.kind() == "{")
}

/// The offset on the line a body's members are indented from: where its
/// declaration or statement starts, however many lines its head takes, and
/// for a lambda or a `when` where its `{` is.
fn anchor(container: Node) -> Option<usize> {
    let open = opening_brace(container)?;
    let owner = match container.kind() {
        "class_body" | "enum_class_body" => container.parent(),
        "block" => container.parent().and_then(|parent| match parent.kind() {
            "function_body" => parent.parent(),
            _ => Some(parent),
        }),
        _ => None,
    };
    Some(owner.unwrap_or(open).start_byte())
}

/// The container that holds the statement or member `token` starts, and
/// that item itself.
fn item_of(token: Node) -> Option<(Node, Node)> {
    let mut node = token;
    while let Some(parent) = node.parent() {
        if CONTAINERS.contains(&parent.kind()) && is_item(parent, node) {
            return Some((parent, node));
        }
        node = parent;
    }
    None
}

/// Whether a member or a top-level item declares a named thing or an
/// initializer that a blank line may separate.
fn is_declaration(node: Node) -> bool {
    matches!(
        node.kind(),
        "function_declaration"
            | "property_declaration"
            | "class_declaration"
            | "object_declaration"
            | "companion_object"
            | "secondary_constructor"
            | "anonymous_initializer"
    )
}

/// Where a declaration's head starts: after its modifiers, so that an
/// annotation on a line of its own does not count as a line of the head.
fn after_modifiers(declaration: Node) -> usize {
    let mut cursor = declaration.walk();
    declaration
        .children(&mut cursor)
        .find(|child| child.kind() == "modifiers")
        .map_or(declaration.start_byte(), |modifiers| modifiers.end_byte())
}

/// Whether a declaration has a `{ }` body: a class, an object or a function
/// with a block.
fn has_body(item: Node) -> bool {
    let mut cursor = item.walk();
    item.children(&mut cursor).any(|child| match child.kind() {
        "class_body" | "enum_class_body" => true,
        "function_body" => child
            .named_child(0)
            .is_some_and(|body| body.kind() == "block"),
        _ => false,
    })
}

fn is_comment(node: Node) -> bool {
    matches!(node.kind(), "line_comment" | "block_comment")
}

/// Whether the last token of `node` is a comment.
fn ends_in_comment(node: Node) -> bool {
    let mut last = node;
    while last.child_count() > 0 {
        let Some(child) = last.child((last.child_count() - 1) as u32) else {
            break;
        };
        last = child;
    }
    is_comment(last)
}

/// Whether `child` of a container is a statement or a member of it, or a
/// comment among them.
fn is_item(parent: Node, child: Node) -> bool {
    match parent.kind() {
        "when_expression" => matches!(
            child.kind(),
            "when_entry" | "line_comment" | "block_comment"
        ),
        "source_file" => true,
        _ => {
            child.kind() != "lambda_parameters"
                && (child.is_named() || child.kind() == "}")
                && opening_brace(parent).is_some_and(|open| open.end_byte() <= child.start_byte())
        }
    }
}

/// The token before `node`.
fn previous_leaf(node: Node) -> Option<Node> {
    let mut current = node;
    let mut previous = loop {
        match current.prev_sibling() {
            Some(sibling) if sibling.end_byte() > sibling.start_byte() => break sibling,
            Some(sibling) => current = sibling,
            None => current = current.parent()?,
        }
    };
    while !ATOMIC.contains(&previous.kind()) {
        let Some(last) = previous
            .child_count()
            .checked_sub(1)
            .and_then(|at| previous.child(at as u32))
        else {
            break;
        };
        previous = last;
    }
    Some(previous)
}

/// Whether one space or none stands between two tokens of a line; `None`
/// where the source decides.
fn space_between(previous: Node, token: Node) -> Option<bool> {
    let (before, after) = (previous.kind(), token.kind());
    if [before, after]
        .iter()
        .any(|kind| matches!(*kind, "line_comment" | "block_comment"))
    {
        return None;
    }
    let parent_of = |node: Node| node.parent().map_or("", |parent| parent.kind());
    let operator = |node: Node| {
        !node.is_named()
            && matches!(parent_of(node), "binary_expression" | "assignment")
            && !node.kind().starts_with("..")
    };
    match (before, after) {
        (_, ",") => Some(false),
        (",", ")" | "]" | ">") => None,
        (",", _) => Some(true),
        ("(" | "[", _) | (_, ")" | "]") => Some(false),
        ("=" | "->", _) | (_, "=" | "->") => Some(true),
        _ if generic(previous) || generic(token) => None,
        _ if operator(previous) || operator(token) => Some(true),
        (_, ":") => match parent_of(token) {
            "class_declaration"
            | "object_declaration"
            | "companion_object"
            | "object_literal"
            | "secondary_constructor"
            | "type_constraint"
            | "type_parameter" => Some(true),
            "variable_declaration" | "parameter" | "function_declaration" | "class_parameter" => {
                Some(false)
            }
            _ => None,
        },
        (":", _) => match parent_of(previous) {
            "annotation" | "file_annotation" | "use_site_target" => None,
            _ => Some(true),
        },
        ("if" | "for" | "while" | "when" | "catch", "(") => Some(true),
        ("{", "}") => None,
        ("{", _) if braces(previous) => Some(true),
        (_, "}") if braces(token) => Some(true),
        (_, "{") if braces(token) && !before.ends_with('@') && before != "label" => Some(true),
        _ => None,
    }
}

/// Whether `node` is a `<` or a `>` of type arguments, which the grammar
/// reads as two comparisons in a row. No real Kotlin compares twice so.
fn generic(node: Node) -> bool {
    let comparison = |node: Node| {
        node.kind() == "binary_expression"
            && node
                .child_by_field_name("operator")
                .is_some_and(|operator| matches!(operator.kind(), "<" | ">"))
    };
    matches!(node.kind(), "<" | ">")
        && node.parent().is_some_and(|parent| {
            comparison(parent)
                && (parent.parent().is_some_and(comparison)
                    || parent.child_by_field_name("left").is_some_and(comparison))
        })
}

/// Whether a brace is one of a body, a block or a lambda.
fn braces(brace: Node) -> bool {
    brace
        .parent()
        .is_some_and(|parent| CONTAINERS.contains(&parent.kind()))
}

/// Whether a brace opens or closes a class, a function or an `if` body. A
/// lambda's or a `when`'s brace is not one of these.
fn body_brace(brace: Node) -> bool {
    brace.parent().is_some_and(|parent| match parent.kind() {
        "class_body" | "enum_class_body" => true,
        "block" => parent
            .parent()
            .is_some_and(|owner| matches!(owner.kind(), "function_body" | "if_expression")),
        _ => false,
    })
}

#[cfg(test)]
#[path = "layout_tests.rs"]
mod tests;
