//! Java formatting as jdtls formats: the Eclipse built-in profile.
//!
//! The formatter works on tokens, as Eclipse's does. It never changes a
//! token, only the whitespace between two, except for comments and text
//! blocks, which it lays out again. Each gap gets line breaks, a space or
//! nothing:
//!
//! - **A line of its own** for every statement and member, each switch
//!   label, a body's braces (`{` stays at the end of the line before),
//!   the statement of a brace-less `if`/`for`/`while`, and what follows a
//!   declaration's leading annotations.
//! - **Blank lines**: at most one is kept where the source had some.
//!   Members are apart by one around methods and member types, and when
//!   fields give way to something else. The package, the imports and each
//!   top-level type are one apart.
//! - **Wraps**: a line break the source has where Eclipse could wrap is
//!   kept. These are after a `,` or `(` of an argument list, around `+`,
//!   `*`, `&&` and the like, before a `.` of a call chain or the `?`/`:`
//!   of a conditional, and before `extends`, `implements` and `throws`.
//!   The kept line is indented two levels past the line the wrapped
//!   expression starts on. A line longer than 120 columns wraps at the
//!   last of these points that fits, outermost expression first; between
//!   two arguments as readily as before the `.` of their call, before the
//!   first argument only when that is not enough.
//! - **Spaces** around binary operators, after commas and keywords, before
//!   a `{`, inside an array initializer's braces. None inside parentheses
//!   or type arguments, around a `.`, or after a method's name.
//!
//! Comments get a space after `//` and single spaces between their words,
//! and wrap at 80 columns, a comment after code under itself. Block
//! comments and javadoc are laid out with a ` * ` on every line, with a
//! blank line before a javadoc's tags, the descriptions of its `@param`s
//! and `@throws` lined up, and an inline tag (`{@code ...}`, a `{@link}`'s
//! reference) or an HTML tag never cut. The file's header comment is left
//! as it is, and so is anything between `@formatter:off` and
//! `@formatter:on`, and a member that does not parse.
//!
//! Range formatting lays out the lines the range reaches: the lines around
//! keep their indentation, and the range's lines are indented from it.

use tree_sitter::Node;

use crate::parser::Position;
use crate::parser::java::GRAMMAR;

mod align;
mod comment;
#[cfg(test)]
mod tests;
mod tree;
use comment::{block_comment, columns, line_comment, text_block};
use tree::{
    Member, code_children, collect_errors, declaration_of, depth_of, is_annotation, member_of,
    parent_kind, root_of, same_operators, space_between, top_of_chain, wraps_at,
};

/// How far a wrapped line is indented past the line its expression starts on.
const CONTINUATION: usize = 2;
/// The column a line wraps at.
const LINE_LENGTH: usize = 120;
/// The column a comment wraps at, counted from where the comment starts.
const COMMENT_LENGTH: usize = 80;

/// What the client asks the indentation to be made of.
#[derive(Clone, Copy, Debug)]
pub struct Options {
    pub tab_size: usize,
    pub insert_spaces: bool,
    /// The longest line, in characters, that a formatter may keep. Java
    /// does not read it.
    pub max_line_length: usize,
    /// The indent of one level, in spaces, from `.editorconfig`. Java does
    /// not read it; Kotlin indents with it instead of `tab_size`.
    pub indent_size: usize,
}

/// One replacement, in the positions of the text as it was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edit {
    pub start: Position,
    pub end: Position,
    pub text: String,
}

/// The edits that format `text`, or only the lines `range` touches. A
/// member that does not parse is left as it is.
pub fn java(text: &str, options: Options, range: Option<(Position, Position)>) -> Vec<Edit> {
    let Some(tree) = GRAMMAR.parse(text) else {
        return Vec::new();
    };
    let root = tree.root_node();
    let mut tokens = Vec::new();
    collect_tokens(root, &mut tokens);
    if tokens.is_empty() {
        return Vec::new();
    }
    let lines = Lines::of(text);
    let range = range.map(|(start, end)| (lines.unclamped(start), lines.unclamped(end)));
    let formatter = Formatter::new(text, options, tokens, range);
    formatter
        .format()
        .into_iter()
        .filter(|piece| text[piece.start..piece.end] != piece.text)
        .map(|piece| Edit {
            start: lines.position(piece.start),
            end: lines.position(piece.end),
            text: piece.text,
        })
        .collect()
}

/// Nodes the formatter takes whole: their insides are not code.
const ATOMIC: &[&str] = &[
    "string_literal",
    "character_literal",
    "line_comment",
    "block_comment",
];

/// Nodes whose `{ ... }` is a body: each member or statement in it is on a
/// line of its own, indented one level past the line the `{` is on.
const BODIES: &[&str] = &[
    "class_body",
    "interface_body",
    "enum_body",
    "annotation_type_body",
    "block",
    "constructor_body",
    "switch_block",
];

/// Declarations whose leading annotations are each on a line of their own.
const ANNOTATED: &[&str] = &[
    "class_declaration",
    "interface_declaration",
    "enum_declaration",
    "record_declaration",
    "annotation_type_declaration",
    "method_declaration",
    "constructor_declaration",
    "compact_constructor_declaration",
    "field_declaration",
    "constant_declaration",
    "local_variable_declaration",
    "annotation_type_element_declaration",
];

const TYPE_DECLARATIONS: &[&str] = &[
    "class_declaration",
    "interface_declaration",
    "enum_declaration",
    "record_declaration",
    "annotation_type_declaration",
];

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

fn is_comment(node: Node) -> bool {
    matches!(node.kind(), "line_comment" | "block_comment")
}

/// How the line a token starts is indented.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Indent {
    /// As a statement or member where it stands.
    Structural,
    /// Two levels past the line the token at this index is on.
    Continuation(usize),
    /// As the line the token at this index is on: an array initializer's
    /// closing brace on a line of its own.
    Closing(usize),
    /// As the token at this index where it starts a line: a comment before
    /// the statement of a brace-less `if`.
    StructuralOf(usize),
}

/// A place a line may wrap: kept where the source breaks the line there,
/// and taken when a line is too long if `long` says so.
#[derive(Clone, Copy, Debug)]
struct WrapPoint {
    indent: Indent,
    /// The expression or list that wraps: a line too long wraps the
    /// outermost first, at the last of its points that fits.
    owner: usize,
    depth: usize,
    long: bool,
    /// The token the Eclipse anchor of a forced wrap is, when it is not the
    /// anchor of `indent`: the last token of a conditional's condition, or
    /// the last token of the innermost receiver of a call chain.
    outer: Option<usize>,
}

/// The whitespace before a token, decided.
#[derive(Clone, Copy, Debug)]
struct Gap {
    breaks: usize,
    space: bool,
    indent: Indent,
    verbatim: bool,
}

/// Text that replaces `start..end` of the source: a gap or a token.
struct Piece {
    start: usize,
    end: usize,
    text: String,
}

struct Formatter<'a, 't> {
    text: &'a str,
    options: Options,
    tokens: Vec<Node<'t>>,
    /// Where a token starts a line of its own, and how it is indented.
    starts: Vec<Option<Indent>>,
    /// The blank lines a token needs before it at least.
    blank_lines: Vec<usize>,
    /// The gap before a token is a place the line may wrap.
    wraps: Vec<Option<WrapPoint>>,
    /// The gap before a token and the token are left as they are.
    verbatim: Vec<bool>,
    /// The leading comments of the file, left as they are.
    header: usize,
    /// The byte offsets of the range to format, when not the whole file.
    /// As jdtls reads a range, a column past the end of its line reaches
    /// into the next.
    range: Option<(usize, usize)>,
}

impl<'a, 't> Formatter<'a, 't> {
    fn new(
        text: &'a str,
        options: Options,
        tokens: Vec<Node<'t>>,
        range: Option<(usize, usize)>,
    ) -> Self {
        let count = tokens.len();
        let mut formatter = Formatter {
            text,
            options,
            tokens,
            starts: vec![None; count],
            blank_lines: vec![0; count],
            wraps: vec![None; count],
            verbatim: vec![false; count],
            header: 0,
            range,
        };
        if let Some(root) = formatter.tokens.first().map(|token| root_of(*token)) {
            formatter.mark(root, 0);
        }
        formatter.mark_verbatim();
        formatter.mark_errors(root_of(formatter.tokens[0]));
        formatter.header = formatter
            .tokens
            .iter()
            .take_while(|token| is_comment(**token))
            .count();
        formatter
    }

    fn source(&self, node: Node) -> &'a str {
        &self.text[node.start_byte()..node.end_byte()]
    }

    /// The index of the first token of `node` that is not a comment.
    fn first_token(&self, node: Node) -> usize {
        let start = node.start_byte();
        let mut index = self
            .tokens
            .partition_point(|token| token.start_byte() < start);
        while index + 1 < self.tokens.len() && is_comment(self.tokens[index]) {
            index += 1;
        }
        index
    }

    /// The index of the token right after `node`.
    /// The index of the first token after `node` that is not a comment.
    fn after(&self, node: Node) -> usize {
        let end = node.end_byte();
        let mut index = self
            .tokens
            .partition_point(|token| token.start_byte() < end);
        while index + 1 < self.tokens.len() && is_comment(self.tokens[index]) {
            index += 1;
        }
        index
    }

    /// The index of the last token of `node` that is not a comment.
    fn last_token(&self, node: Node) -> usize {
        let mut index = self.after(node) - 1;
        while index > 0 && is_comment(self.tokens[index]) {
            index -= 1;
        }
        index
    }

    /// The last token of the innermost receiver of a call chain `call`.
    /// For `foo(...).bar()` that is the `)` of the first call.
    fn receiver_end(&self, call: Node) -> usize {
        let mut current = call;
        while let Some(object) = current
            .child_by_field_name("object")
            .filter(|object| object.kind() == "method_invocation")
        {
            current = object;
        }
        let anchor = current.child_by_field_name("object").unwrap_or(current);
        self.last_token(anchor)
    }

    fn index_of(&self, token: Node) -> usize {
        self.tokens
            .partition_point(|other| other.start_byte() < token.start_byte())
    }

    fn start(&mut self, index: usize, indent: Indent) {
        if index < self.tokens.len() && index > 0 {
            self.starts[index].get_or_insert(indent);
        }
    }

    fn need_blank_lines(&mut self, node: Node, count: usize) {
        if count == 0 {
            return;
        }
        let mut index = self.first_token(node);
        // The comments a declaration leads with come with it.
        while index > 0 && is_comment(self.tokens[index - 1]) {
            let comment = self.tokens[index - 1];
            let before = if index >= 2 {
                self.tokens[index - 2].end_byte()
            } else {
                0
            };
            if !self.text[before..comment.start_byte()].contains('\n') {
                break;
            }
            index -= 1;
        }
        self.blank_lines[index] = self.blank_lines[index].max(count);
    }

    fn wrap(&mut self, index: usize, point: WrapPoint) {
        if index < self.tokens.len() && self.wraps[index].is_none() {
            self.wraps[index] = Some(point);
        }
    }

    /// Lines, blank lines and wrap points, from the tree.
    fn mark(&mut self, node: Node<'t>, depth: usize) {
        let kind = node.kind();
        let children = code_children(node);
        match kind {
            "program" => self.mark_program(&children),
            _ if BODIES.contains(&kind) => self.mark_body(node, &children),
            "enum_body_declarations" => {
                for child in children
                    .iter()
                    .skip_while(|child| child.kind() != ";")
                    .skip(1)
                {
                    self.start(self.first_token(*child), Indent::Structural);
                }
                self.mark_members(node, &children);
            }
            "switch_block_statement_group" => {
                let mut statements = 0;
                for child in &children {
                    match child.kind() {
                        "switch_label" => self.start(self.first_token(*child), Indent::Structural),
                        ":" => {}
                        "block" if statements == 0 => statements += 1,
                        _ => {
                            statements += 1;
                            self.start(self.first_token(*child), Indent::Structural);
                        }
                    }
                }
            }
            "if_statement" => {
                let consequence = node.child_by_field_name("consequence");
                let braced = consequence.is_some_and(|body| body.kind() == "block");
                if let Some(body) = consequence.filter(|_| !braced) {
                    self.start(self.first_token(body), Indent::Structural);
                }
                if let Some(alternative) = node.child_by_field_name("alternative") {
                    if !braced
                        && let Some(keyword) = children.iter().find(|child| child.kind() == "else")
                    {
                        self.start(self.index_of(*keyword), Indent::Structural);
                    }
                    if !matches!(alternative.kind(), "block" | "if_statement") {
                        self.start(self.first_token(alternative), Indent::Structural);
                    }
                }
            }
            "for_statement" | "enhanced_for_statement" | "while_statement" | "do_statement" => {
                if let Some(body) = node.child_by_field_name("body")
                    && body.kind() != "block"
                {
                    self.start(self.first_token(body), Indent::Structural);
                    if kind == "do_statement"
                        && let Some(keyword) = children.iter().find(|child| child.kind() == "while")
                    {
                        self.start(self.index_of(*keyword), Indent::Structural);
                    }
                }
            }
            "modifiers" => {
                let annotated = node
                    .parent()
                    .is_some_and(|parent| ANNOTATED.contains(&parent.kind()));
                if annotated {
                    for child in children.iter().take_while(|child| is_annotation(**child)) {
                        self.start(self.after(*child), Indent::Structural);
                    }
                }
            }
            "package_declaration" => {
                for child in children.iter().filter(|child| is_annotation(**child)) {
                    self.start(self.after(*child), Indent::Structural);
                }
            }
            "resource_specification" => {
                let anchor = node.parent().map_or(0, |owner| self.first_token(owner));
                for (index, child) in children.iter().enumerate() {
                    let next = children.get(index + 1);
                    if child.kind() == ";" && next.is_some_and(|next| next.kind() != ")") {
                        self.start(self.after(*child), Indent::Continuation(anchor));
                    }
                }
            }
            _ => {}
        }
        self.mark_wraps(node, &children, depth);
        let mut cursor = node.walk();
        for child in node.children(&mut cursor) {
            self.mark(child, depth + 1);
        }
    }

    fn mark_program(&mut self, children: &[Node<'t>]) {
        let mut previous: Option<&str> = None;
        for child in children {
            self.start(self.first_token(*child), Indent::Structural);
            let kind = child.kind();
            let blank = match (previous, kind) {
                (None, _) => 0,
                (Some("package_declaration"), _) => 1,
                (Some("import_declaration"), "import_declaration") => 0,
                (Some("import_declaration"), _) => 1,
                (Some(_), ";") => 0,
                (Some(_), _) => 1,
            };
            self.need_blank_lines(*child, blank);
            if kind != ";" {
                previous = Some(kind);
            }
        }
    }

    fn mark_body(&mut self, node: Node<'t>, children: &[Node<'t>]) {
        let is_enum = node.kind() == "enum_body";
        let mut constants = false;
        for child in children.iter().skip(1) {
            match child.kind() {
                "enum_constant" if is_enum => {
                    if !constants {
                        self.start(self.first_token(*child), Indent::Structural);
                    }
                    constants = true;
                }
                "," if is_enum => {}
                "enum_body_declarations" if constants => {}
                ";" if !is_enum && node.kind() != "block" && node.kind() != "constructor_body" => {}
                _ => self.start(self.first_token(*child), Indent::Structural),
            }
        }
        if matches!(
            node.kind(),
            "class_body" | "interface_body" | "annotation_type_body"
        ) {
            self.mark_members(node, children);
        }
    }

    /// The blank lines between a type's members.
    fn mark_members(&mut self, node: Node<'t>, children: &[Node<'t>]) {
        let mut previous: Option<Member> = None;
        if node.kind() == "enum_body_declarations" {
            let has_constants = node.parent().is_some_and(|body| {
                code_children(body)
                    .iter()
                    .any(|child| child.kind() == "enum_constant")
            });
            if has_constants {
                previous = Some(Member::Constants);
            }
        }
        for child in children {
            let Some(member) = Member::of(child.kind()) else {
                continue;
            };
            if let Some(previous) = previous {
                let mut blank = match member {
                    Member::Field | Member::Initializer | Member::Constants => 0,
                    Member::Type | Member::Method => 1,
                };
                if !previous.same_chunk(member) {
                    blank = 1;
                }
                self.need_blank_lines(*child, blank);
            }
            previous = Some(member);
        }
    }

    fn mark_wraps(&mut self, node: Node<'t>, children: &[Node<'t>], depth: usize) {
        let kind = node.kind();
        let point = |owner: Node, long: bool, this: &Self| WrapPoint {
            indent: Indent::Continuation(this.first_token(owner)),
            owner: owner.id(),
            depth: depth_of(owner),
            long,
            outer: None,
        };
        match kind {
            "argument_list" | "formal_parameters" | "inferred_parameters" => {
                // Wrapped arguments are indented past the call, but a line
                // too long wraps the call's chain before its arguments. A
                // lambda's parameters are not wrapped for length.
                let owner = node.parent().unwrap_or(node);
                let long = owner.kind() != "lambda_expression";
                // A call's arguments are indented past its name.
                let anchor = match owner.child_by_field_name("name") {
                    Some(name) if owner.kind() == "method_invocation" => self.index_of(name),
                    _ => self.first_token(owner),
                };
                // Between two arguments a line wraps as readily as before a
                // `.` of the call's chain; before the first, only once that
                // is not enough.
                let chain = top_of_chain(owner, |parent, child| {
                    parent.kind() == "method_invocation"
                        && parent
                            .child_by_field_name("object")
                            .map(|object| object.id())
                            == Some(child.id())
                });
                for (index, child) in children.iter().enumerate() {
                    let empty = children
                        .get(index + 1)
                        .is_some_and(|next| next.kind() == ")");
                    let group = match child.kind() {
                        "(" => node,
                        "," => chain,
                        _ => continue,
                    };
                    let at = self.after(*child);
                    let point = WrapPoint {
                        indent: Indent::Continuation(anchor),
                        owner: group.id(),
                        depth: depth_of(group),
                        long: long && !empty,
                        outer: None,
                    };
                    self.wrap(at, point);
                }
            }
            "array_initializer" | "element_value_array_initializer" => {
                let open = self.first_token(node);
                for (index, child) in children.iter().enumerate() {
                    match child.kind() {
                        "{" => self.wrap(self.after(*child), point(node, false, self)),
                        // A trailing comma leaves the break before `}` to it.
                        "," if children
                            .get(index + 1)
                            .is_some_and(|next| next.kind() == "}") => {}
                        "," => self.wrap(self.after(*child), point(node, true, self)),
                        "}" => {
                            let at = self.index_of(*child);
                            self.wrap(
                                at,
                                WrapPoint {
                                    indent: Indent::Closing(open),
                                    owner: node.id(),
                                    depth,
                                    long: false,
                                    outer: None,
                                },
                            );
                        }
                        _ => {}
                    }
                }
            }
            "enum_body" => {
                for child in children.iter().filter(|child| child.kind() == ",") {
                    let next = self.after(*child);
                    let is_constant = self
                        .tokens
                        .get(next)
                        .is_some_and(|token| token.kind() != ";" && token.kind() != "}");
                    if is_constant {
                        self.wrap(
                            next,
                            WrapPoint {
                                indent: Indent::Structural,
                                owner: node.id(),
                                depth,
                                long: true,
                                outer: None,
                            },
                        );
                    }
                }
            }
            "field_declaration"
            | "local_variable_declaration"
            | "constant_declaration"
            | "type_list"
            | "throws" => {
                let owner = match kind {
                    "type_list" | "throws" => declaration_of(node),
                    _ => node,
                };
                for child in children.iter().filter(|child| child.kind() == ",") {
                    self.wrap(self.after(*child), point(owner, true, self));
                }
                if kind == "throws" {
                    self.wrap(self.first_token(node), point(owner, true, self));
                }
            }
            "superclass" | "super_interfaces" | "permits" => {
                let owner = declaration_of(node);
                self.wrap(self.first_token(node), point(owner, true, self));
            }
            "binary_expression" => {
                if let Some(operator) = node.child_by_field_name("operator")
                    && wraps_at(operator.kind())
                {
                    let owner = top_of_chain(node, |parent, child| {
                        parent.kind() == "binary_expression"
                            && parent
                                .child_by_field_name("operator")
                                .is_some_and(|op| same_operators(op.kind(), operator.kind()))
                            && parent.child_by_field_name("left").map(|left| left.id())
                                == Some(child.id())
                    });
                    let at = self.index_of(operator);
                    self.wrap(at, point(owner, true, self));
                    self.wrap(at + 1, point(owner, false, self));
                }
            }
            "ternary_expression" => {
                // A conditional nested in another's alternative wraps two
                // levels past the line it starts on, each deeper than the last.
                // Eclipse anchors a forced wrap before `?` or `:` on the
                // last token of the condition.
                let outer = node
                    .child_by_field_name("condition")
                    .map(|condition| self.last_token(condition));
                for child in children
                    .iter()
                    .filter(|child| matches!(child.kind(), "?" | ":"))
                {
                    let at = self.index_of(*child);
                    self.wrap(at, WrapPoint { outer, ..point(node, true, self) });
                }
            }
            "method_invocation" => {
                let owner = top_of_chain(node, |parent, child| {
                    parent.kind() == "method_invocation"
                        && parent
                            .child_by_field_name("object")
                            .map(|object| object.id())
                            == Some(child.id())
                });
                // Eclipse wraps before a `.` that follows a call or a
                // literal, never one after a name (`errors.add(…)` stays
                // together).
                let after_a_call = node.child_by_field_name("object").is_some_and(|object| {
                    matches!(
                        object.kind(),
                        "method_invocation"
                            | "object_creation_expression"
                            | "string_literal"
                            | "parenthesized_expression"
                    )
                });
                // Eclipse anchors a forced wrap before `.` on the last token
                // of the innermost receiver of the chain.
                let outer = Some(self.receiver_end(node));
                for child in children
                    .iter()
                    .filter(|child| child.kind() == "." && after_a_call)
                {
                    let at = self.index_of(*child);
                    self.wrap(at, WrapPoint { outer, ..point(owner, true, self) });
                }
            }
            _ => {}
        }
    }

    /// `@formatter:off` to `@formatter:on`, both comments included, and
    /// the gap before the first when it starts its line.
    fn mark_verbatim(&mut self) {
        let mut off = false;
        for index in 0..self.tokens.len() {
            let token = self.tokens[index];
            if is_comment(token) {
                let source = self.source(token);
                if !off && source.contains("@formatter:off") {
                    off = true;
                    // The line of the comment is indented, unless the
                    // comment starts it.
                    let line_start = self.text[..token.start_byte()]
                        .rfind('\n')
                        .map_or(0, |at| at + 1);
                    self.verbatim[index] = line_start == token.start_byte();
                    continue;
                } else if off && source.contains("@formatter:on") {
                    self.verbatim[index] = true;
                    off = false;
                    continue;
                }
            }
            self.verbatim[index] = off;
        }
    }

    /// Whether the gap before a token is in the range to format: one that
    /// ends where the range starts or starts where it ends is.
    fn in_range(&self, index: usize) -> bool {
        let Some((from, to)) = self.range else {
            return true;
        };
        let start = if index == 0 {
            0
        } else {
            self.tokens[index - 1].end_byte()
        };
        let end = self.tokens[index].start_byte();
        end >= from && start < to
    }

    /// Whether a token is in the range to format.
    fn token_in_range(&self, token: Node) -> bool {
        self.range
            .is_none_or(|(from, to)| token.start_byte() <= to && token.end_byte() >= from)
    }

    /// The inside of each member that does not parse.
    fn mark_errors(&mut self, root: Node<'t>) {
        if !root.has_error() {
            return;
        }
        let mut broken = Vec::new();
        collect_errors(root, &mut broken);
        for error in broken {
            let member = member_of(error);
            let (start, end) = (member.start_byte(), member.end_byte());
            for index in 1..self.tokens.len() {
                let token = self.tokens[index];
                if token.start_byte() > start && token.start_byte() < end {
                    self.verbatim[index] = true;
                }
            }
        }
    }

    fn newlines_before(&self, index: usize) -> usize {
        let start = self.tokens[index - 1].end_byte();
        let end = self.tokens[index].start_byte();
        self.text[start..end].matches('\n').count()
    }

    /// The gap before each token, the first one's included.
    fn gaps(&self, forced: &[bool]) -> Vec<Gap> {
        (0..self.tokens.len())
            .map(|index| self.gap(index, forced[index]))
            .collect()
    }

    fn gap(&self, index: usize, forced: bool) -> Gap {
        let none = Gap {
            breaks: 0,
            space: false,
            indent: Indent::Structural,
            verbatim: false,
        };
        if index == 0 {
            return none;
        }
        if self.verbatim[index] || index <= self.header || !self.in_range(index) {
            return Gap {
                verbatim: true,
                ..none
            };
        }
        let previous = self.tokens[index - 1];
        let token = self.tokens[index];
        let newlines = self.newlines_before(index);
        let line = |indent: Indent| Gap {
            breaks: newlines.clamp(1, 2).max(self.blank_lines[index] + 1),
            space: false,
            indent,
            verbatim: false,
        };
        if previous.kind() == "line_comment" {
            return line(self.after_comment(index));
        }
        if is_comment(token) && newlines == 0 {
            return Gap {
                space: true,
                ..none
            };
        }
        if previous.kind() == "block_comment" && newlines == 0 {
            let space = !matches!(token.kind(), "," | ";" | ")");
            return Gap { space, ..none };
        }
        if is_comment(token) {
            return line(self.indent_of_comment_line(index));
        }
        if is_comment(previous) {
            return line(self.after_comment(index));
        }
        if let Some(indent) = self.starts[index] {
            return line(indent);
        }
        if let Some(point) = self.wraps[index]
            && (newlines > 0 || forced)
        {
            return Gap {
                breaks: 1,
                space: false,
                indent: point.indent,
                verbatim: false,
            };
        }
        Gap {
            space: space_between(previous, token),
            ..none
        }
    }

    /// How a token a comment pushes onto a line of its own is indented: as
    /// where it would start a line anyway, as a part of its statement such
    /// as an `else`, or as a wrapped line inside an expression.
    fn after_comment(&self, index: usize) -> Indent {
        if let Some(indent) = self.starts[index].or(self.wraps[index].map(|point| point.indent)) {
            return indent;
        }
        let token = self.tokens[index];
        if is_comment(token) {
            return self.indent_of_comment_line(index);
        }
        let kind = parent_kind(token);
        let in_statement = kind.ends_with("_statement")
            || kind.ends_with("_declaration")
            || matches!(kind, "catch_clause" | "finally_clause" | "switch_label");
        if in_statement {
            return Indent::Structural;
        }
        match self.expression_anchor(index) {
            Some(anchor) => Indent::Continuation(anchor),
            None => Indent::Structural,
        }
    }

    /// A comment on a line of its own is indented as the statement or
    /// member it stands among, or inside an expression as a wrapped line.
    fn indent_of_comment_line(&self, index: usize) -> Indent {
        let token = self.tokens[index];
        let among_members = token.parent().is_some_and(|parent| {
            let kind = parent.kind();
            BODIES.contains(&kind)
                || matches!(
                    kind,
                    "program" | "enum_body_declarations" | "switch_block_statement_group"
                )
        });
        if among_members || index == 0 {
            return Indent::Structural;
        }
        // Inside an expression, as the line it comes before when that
        // line wraps there, else as the line before.
        let next = (index + 1..self.tokens.len()).find(|&at| !is_comment(self.tokens[at]));
        if let Some(next) = next {
            if self.starts[next] == Some(Indent::Structural) {
                return Indent::StructuralOf(next);
            }
            if let Some(point) = self.wraps[next] {
                return point.indent;
            }
        }
        Indent::Closing(index - 1)
    }

    /// The token a line inside an expression is indented past: the start
    /// of the innermost expression that wraps and starts before it.
    fn expression_anchor(&self, index: usize) -> Option<usize> {
        let mut current = self.tokens[index];
        while let Some(parent) = current.parent() {
            let kind = parent.kind();
            if BODIES.contains(&kind)
                || matches!(
                    kind,
                    "program" | "enum_body_declarations" | "switch_block_statement_group"
                )
            {
                return self
                    .statement_of(self.tokens[index])
                    .map(|statement| self.first_token(statement))
                    .filter(|&anchor| anchor < index);
            }
            let wraps = matches!(
                kind,
                "ternary_expression"
                    | "binary_expression"
                    | "argument_list"
                    | "formal_parameters"
                    | "array_initializer"
                    | "element_value_array_initializer"
                    | "method_invocation"
            );
            if wraps {
                let anchor = match (kind, parent.parent()) {
                    ("argument_list", Some(call)) => match call.child_by_field_name("name") {
                        Some(name) if call.kind() == "method_invocation" => self.index_of(name),
                        _ => self.first_token(call),
                    },
                    _ => self.first_token(parent),
                };
                if anchor < index {
                    return Some(anchor);
                }
            }
            current = parent;
        }
        None
    }

    /// The statement or member `node` is in.
    fn statement_of(&self, node: Node<'t>) -> Option<Node<'t>> {
        let mut current = node;
        while let Some(parent) = current.parent() {
            let kind = parent.kind();
            if BODIES.contains(&kind)
                || matches!(
                    kind,
                    "program" | "enum_body_declarations" | "switch_block_statement_group"
                )
            {
                return Some(current);
            }
            current = parent;
        }
        None
    }

    /// The structural indentation of a token starting a line, given the
    /// indentation of the lines before it.
    fn structural(&self, index: usize, indent_of_token: &dyn Fn(usize) -> usize) -> usize {
        let token = self.tokens[index];
        let mut extra = 0;
        let mut child = token;
        while let Some(parent) = child.parent() {
            let kind = parent.kind();
            if BODIES.contains(&kind) {
                let open = parent.child(0);
                let close = parent.child(parent.child_count().saturating_sub(1) as u32);
                let is = |node: Option<Node>| node.is_some_and(|node| node.id() == child.id());
                if is(open) {
                    child = parent;
                    continue;
                }
                // A body is indented past the line its statement or
                // expression starts on, wherever its `{` is.
                let owner = parent
                    .parent()
                    .filter(|owner| owner.kind() != "program")
                    .unwrap_or(parent);
                let anchor = if BODIES.contains(&owner.kind()) {
                    open.map_or(0, |open| self.index_of(open))
                } else {
                    self.first_token(owner)
                };
                let open_line = indent_of_token(anchor);
                if is(close) {
                    return open_line + extra;
                }
                return open_line + 1 + extra;
            }
            extra += match kind {
                "if_statement" => {
                    let is_field = |name| {
                        parent.child_by_field_name(name).map(|node| node.id()) == Some(child.id())
                    };
                    let consequence = is_field("consequence") && child.kind() != "block";
                    let alternative = is_field("alternative")
                        && !matches!(child.kind(), "block" | "if_statement");
                    usize::from(consequence || alternative)
                }
                "for_statement" | "enhanced_for_statement" | "while_statement" | "do_statement" => {
                    let is_body = parent.child_by_field_name("body").map(|node| node.id())
                        == Some(child.id());
                    usize::from(is_body && child.kind() != "block")
                }
                "switch_block_statement_group" => {
                    usize::from(!matches!(child.kind(), "switch_label" | ":"))
                }
                _ => 0,
            };
            child = parent;
        }
        extra
    }

    /// Every gap and token laid out, wrapping the lines that are too long.
    fn format(&self) -> Vec<Piece> {
        let mut forced = vec![false; self.tokens.len()];
        loop {
            let gaps = self.gaps(&forced);
            let indents = self.indents(&gaps);
            match self.too_long(&gaps, &indents, &forced) {
                Some(index) => forced[index] = true,
                None => return self.pieces(&gaps, &indents),
            }
        }
    }

    /// The indentation of the line each token is on.
    fn indents(&self, gaps: &[Gap]) -> Vec<usize> {
        let mut indents: Vec<usize> = vec![0; self.tokens.len()];
        let mut current = 0;
        for index in 0..self.tokens.len() {
            let gap = gaps[index];
            let starts_line =
                index == 0 || gap.breaks > 0 || (gap.verbatim && self.newlines_before(index) > 0);
            if starts_line {
                current = if gap.verbatim || index <= self.header {
                    self.source_indent(index)
                } else {
                    match gap.indent {
                        Indent::Structural => self.structural(index, &|at| indents[at]),
                        Indent::Continuation(anchor) => indents[anchor.min(index)] + CONTINUATION,
                        Indent::Closing(open) => indents[open.min(index)],
                        Indent::StructuralOf(next) => self.structural(next, &|at| indents[at]),
                    }
                };
            }
            indents[index] = current;
        }
        indents
    }

    /// The indentation the source gives the line of a token, in levels: a
    /// part of a level counts as a whole one.
    fn source_indent(&self, index: usize) -> usize {
        let start = self.tokens[index].start_byte();
        let line_start = self.text[..start].rfind('\n').map_or(0, |at| at + 1);
        let line = &self.text[line_start..start];
        let leading = &line[..line.len() - line.trim_start().len()];
        let width = columns(leading, self.options.tab_size);
        width.div_ceil(self.options.tab_size.max(1))
    }

    /// Whitespace that takes a wrapped trailing comment to `column`. With
    /// tabs it goes to the next tab stop (a column that is one already stays):
    /// jdtls 1.63.0 rounds up. With spaces it reaches `column` exactly.
    fn alignment(&self, column: usize) -> String {
        let tab = self.options.tab_size.max(1);
        if self.options.insert_spaces {
            " ".repeat(column)
        } else {
            "\t".repeat(column.div_ceil(tab))
        }
    }

    fn indentation(&self, levels: usize) -> String {
        if self.options.insert_spaces {
            " ".repeat(levels * self.options.tab_size)
        } else {
            "\t".repeat(levels)
        }
    }

    /// The first token where a line that is too long wraps.
    fn too_long(&self, gaps: &[Gap], indents: &[usize], forced: &[bool]) -> Option<usize> {
        let mut index = 0;
        while index < self.tokens.len() {
            let mut end = index + 1;
            while end < self.tokens.len()
                && gaps[end].breaks == 0
                && !self.newline_in_verbatim(gaps, end)
            {
                end += 1;
            }
            let wrapped = self.wrap_in_line(index, end, gaps, indents, forced);
            let forced_at = self.force_wrap(index, end, gaps, indents, forced);
            let next = match (wrapped, forced_at) {
                (Some(wrap), Some(force)) => Some(wrap.min(force)),
                (wrap, force) => wrap.or(force),
            };
            if let Some(at) = next {
                return Some(at);
            }
            index = end;
        }
        None
    }

    /// Eclipse's force wrap (WrapExecutor.checkForceWrap, with
    /// wrap_outer_expressions_when_nested): the line of tokens `start..end`
    /// starts with a token that can wrap, and a later token that can wrap
    /// would get a smaller indent on a line of its own. That token wraps,
    /// also when the line is short. Returns the first such token.
    fn force_wrap(
        &self,
        start: usize,
        end: usize,
        gaps: &[Gap],
        indents: &[usize],
        forced: &[bool],
    ) -> Option<usize> {
        let first = self.wraps[start]?;
        if gaps[start].breaks == 0 || matches!(first.indent, Indent::Closing(_)) {
            return None;
        }
        (start + 1..end).find(|&index| {
            if forced[index] || gaps[index].verbatim {
                return false;
            }
            let Some(point) = self.wraps[index] else {
                return false;
            };
            let own = match point.indent {
                Indent::Closing(_) => return false,
                Indent::Structural => self.structural(index, &|at| indents[at]),
                Indent::Continuation(anchor) => {
                    indents[point.outer.unwrap_or(anchor).min(index)] + CONTINUATION
                }
                Indent::StructuralOf(_) => return false,
            };
            own < indents[start]
        })
    }

    fn newline_in_verbatim(&self, gaps: &[Gap], index: usize) -> bool {
        gaps[index].verbatim && self.newlines_before(index) > 0
    }

    /// Where the line of tokens `start..end` wraps, if it is too long.
    fn wrap_in_line(
        &self,
        start: usize,
        end: usize,
        gaps: &[Gap],
        indents: &[usize],
        forced: &[bool],
    ) -> Option<usize> {
        let tab = self.options.tab_size;
        let mut width = indents[start] * tab;
        let mut ends = Vec::with_capacity(end - start);
        for (index, gap) in gaps.iter().enumerate().take(end).skip(start) {
            let token = self.tokens[index];
            if index > start && gap.space {
                width += 1;
            }
            if is_comment(token) && index > start {
                ends.push(width);
                continue;
            }
            let source = self.source(token);
            let first_line = source.split('\n').next().unwrap_or_default();
            width += first_line.chars().count();
            ends.push(width);
            if source.contains('\n') {
                break;
            }
        }
        let longest = ends.iter().copied().max().unwrap_or(0);
        if longest <= LINE_LENGTH {
            return None;
        }
        let candidates: Vec<(usize, WrapPoint)> = (start + 1..start + ends.len())
            .filter(|&index| !forced[index] && !gaps[index].verbatim)
            .filter_map(|index| Some((index, self.wraps[index].filter(|point| point.long)?)))
            .collect();
        let outermost = candidates.iter().map(|(_, point)| point.depth).min()?;
        let group = candidates
            .iter()
            .find(|(_, point)| point.depth == outermost)
            .map(|(_, point)| point.owner)?;
        let in_group: Vec<usize> = candidates
            .iter()
            .filter(|(_, point)| point.owner == group)
            .map(|(index, _)| *index)
            .collect();
        let fits = |index: usize| ends[index - 1 - start] <= LINE_LENGTH;
        let greedy = in_group
            .iter()
            .rev()
            .find(|&&index| fits(index))
            .or_else(|| in_group.first())
            .copied()?;
        // What is left after a wrap at `index`, from its continuation.
        let continuation = (indents[start] + CONTINUATION) * tab;
        let rest_fits = |index: usize| {
            let before = ends[index - 1 - start];
            continuation + longest.saturating_sub(before + 1) <= LINE_LENGTH
        };
        if fits(greedy) && rest_fits(greedy) {
            return Some(greedy);
        }
        // One wrap deeper that makes both lines fit costs Eclipse less than
        // the outer one and more after it.
        let single = candidates
            .iter()
            .filter(|(index, _)| fits(*index) && rest_fits(*index))
            .min_by_key(|(index, point)| (point.depth, std::cmp::Reverse(*index)))
            .map(|(index, _)| *index);
        Some(single.unwrap_or(greedy))
    }

    /// The text of each gap and of each token that is laid out again.
    fn pieces(&self, gaps: &[Gap], indents: &[usize]) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let tab = self.options.tab_size;
        // The column the formatted text has reached, for a trailing
        // comment to wrap under itself.
        let mut column = 0;
        let advance = |column: usize, text: &str| match text.rfind('\n') {
            Some(at) => columns(&text[at + 1..], tab),
            None => column + columns(text, tab),
        };
        for (index, token) in self.tokens.iter().enumerate() {
            let gap = gaps[index];
            let start = if index == 0 {
                0
            } else {
                self.tokens[index - 1].end_byte()
            };
            let end = token.start_byte();
            let text = if index == 0 && !self.in_range(0) {
                self.text[start..end].to_owned()
            } else if index == 0 {
                // At most one blank line before the first token.
                let blank = self.text[start..end].contains('\n');
                if blank { "\n" } else { "" }.to_owned()
            } else if gap.verbatim {
                self.text[start..end].to_owned()
            } else if gap.breaks > 0 {
                "\n".repeat(gap.breaks) + &self.indentation(indents[index])
            } else if gap.space {
                " ".to_owned()
            } else {
                String::new()
            };
            column = advance(column, &text);
            pieces.extend(self.clipped(Piece { start, end, text }));
            let source = self.source(*token);
            let tag = is_comment(*token) && source.contains("@formatter:");
            if gap.verbatim || tag || index < self.header || !self.token_in_range(*token) {
                column = advance(column, source);
                continue;
            }
            let indent = self.indentation(indents[index]);
            let starts_line = index == 0 || gap.breaks > 0;
            let laid_out = match token.kind() {
                "line_comment" if starts_line => Some(line_comment(
                    source,
                    &indent,
                    columns(&indent, self.options.tab_size),
                )),
                "line_comment" => Some(line_comment(source, &self.alignment(column), column)),
                "block_comment" => Some(block_comment(source, &indent, starts_line)),
                "string_literal" if source.starts_with("\"\"\"") => Some(text_block(
                    source,
                    &self.indentation(indents[index] + CONTINUATION),
                    self.options.tab_size,
                )),
                _ => None,
            };
            column = advance(column, laid_out.as_deref().unwrap_or(source));
            if let Some(text) = laid_out {
                // Only the whitespace of a comment changes, as jdtls writes it.
                let edits = align::gap_edits(source, &text, token.kind() == "string_literal");
                match edits {
                    Some(edits) => {
                        pieces.extend(edits.into_iter().map(|(start, end, text)| Piece {
                            start: token.start_byte() + start,
                            end: token.start_byte() + end,
                            text,
                        }))
                    }
                    None => pieces.push(Piece {
                        start: token.start_byte(),
                        end: token.end_byte(),
                        text,
                    }),
                }
            }
        }
        if let Some(last) = self
            .tokens
            .last()
            .filter(|last| self.range.is_none_or(|(_, to)| last.end_byte() <= to))
        {
            let rest = &self.text[last.end_byte()..];
            let text = if rest.contains('\n') { "\n" } else { "" };
            pieces.push(Piece {
                start: last.end_byte(),
                end: self.text.len(),
                text: text.to_owned(),
            });
        }
        pieces
    }

    /// A gap as far as it is in the range to format. The part of a gap
    /// before the range stays: the rest of the gap's line breaks follow
    /// it, and when they cannot, the line is indented on from where that
    /// part leaves it.
    fn clipped(&self, piece: Piece) -> Option<Piece> {
        let Some((from, _)) = self.range else {
            return Some(piece);
        };
        if piece.start >= from
            || piece.end < from
            || self.text[piece.start..piece.end] == piece.text
        {
            return Some(piece);
        }
        let before = &self.text[piece.start..from.min(piece.end)];
        if let Some(rest) = piece.text.strip_prefix(before) {
            return Some(Piece {
                start: from,
                end: piece.end,
                text: rest.to_owned(),
            });
        }
        let (Some(source_at), Some(at)) = (before.rfind('\n'), piece.text.rfind('\n')) else {
            return None;
        };
        let missing = piece
            .text
            .matches('\n')
            .count()
            .saturating_sub(before.matches('\n').count());
        let tab = self.options.tab_size;
        let target = columns(&piece.text[at + 1..], tab);
        let text = if missing > 0 {
            "\n".repeat(missing) + &piece.text[at + 1..]
        } else {
            let present = columns(&before[source_at + 1..], tab).div_ceil(tab.max(1)) * tab;
            self.indentation(target.saturating_sub(present) / tab.max(1))
        };
        Some(Piece {
            start: from,
            end: piece.end,
            text,
        })
    }
}

/// Byte offsets and LSP positions of one text.
pub(super) struct Lines<'a> {
    text: &'a str,
    starts: Vec<usize>,
}

impl<'a> Lines<'a> {
    pub(super) fn of(text: &'a str) -> Self {
        let starts = std::iter::once(0)
            .chain(text.match_indices('\n').map(|(at, _)| at + 1))
            .collect();
        Lines { text, starts }
    }

    pub(super) fn position(&self, offset: usize) -> Position {
        let line = self.starts.partition_point(|&start| start <= offset) - 1;
        let column = self.text[self.starts[line]..offset].encode_utf16().count();
        Position {
            line: line as u32,
            column: column as u32,
        }
    }

    /// The offset `at` names, its column counted on past the end of its line.
    fn unclamped(&self, at: Position) -> usize {
        let Some(&start) = self.starts.get(at.line as usize) else {
            return self.text.len();
        };
        let mut units = at.column as usize;
        for (offset, character) in self.text[start..].char_indices() {
            if units == 0 {
                return start + offset;
            }
            units = units.saturating_sub(character.len_utf16());
        }
        self.text.len()
    }

    #[cfg(test)]
    fn offset(&self, at: Position) -> usize {
        let Some(&start) = self.starts.get(at.line as usize) else {
            return self.text.len();
        };
        let mut units = at.column as usize;
        for (offset, character) in self.text[start..].char_indices() {
            if units == 0 || character == '\n' {
                return start + offset;
            }
            units = units.saturating_sub(character.len_utf16());
        }
        self.text.len()
    }
}
