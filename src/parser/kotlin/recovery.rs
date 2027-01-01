//! Repair of a `}` that closes a body on the line of its last member, for the
//! document symbols only.
//!
//! Root cause (tree-sitter-kotlin-ng 1.1.0, not javak): `class_body` and
//! `enum_class_body` need a hidden separator after every member, also after
//! the last member before `}`. The external scanner makes that separator only
//! at a line break, a `;`, the end of the file or before `import`. So a `}`
//! on the same line as the last member (`interface A { companion object { fun
//! f() {} } }`) leaves that member without its end, and the parse gives an
//! `ERROR` node.
//!
//! Kotlin grammar: `classMemberDeclarations: {classMemberDeclaration [semis]}`
//! (the separator after a member is optional), and `enumClassBody: '{'
//! [enumEntries] [';' classMemberDeclarations] '}'`. So the text without the
//! separator is valid Kotlin. The repair writes a `;` where the source has a
//! space or a tab, so every position stays where it is. The grammar also
//! accepts a `;` before a `}` in a function, a lambda and a `when`.
//!
//! A file whose tree has no `ERROR` node is never repaired. A repair is kept
//! only when its `ERROR` nodes cover fewer bytes than before. The text of
//! each node that holds a repaired place is read from the file as written, so
//! a property's range does not end at the added `;`.

use crate::parser::treesitter::offset_of;
use crate::parser::{Position, Syn};

/// The tree of `text` with its misread declarations and its same-line `}`
/// repaired; `parse` reads a text into a tree. The repairs run in this order:
/// the annotated declarations ([`unannotated`]), then the `;` before a `}`.
/// Each repair works on the text and the tree of the one before it, and every
/// node keeps its position and text as written in `text`.
pub fn recovered(text: &str, parse: impl Fn(&str) -> Option<Syn>) -> Option<Syn> {
    let tree = parse(text)?;
    let plan = Plan::of(&tree);
    if !has_error(&tree) && plan.parts.is_empty() {
        return Some(tree);
    }
    let (repaired_text, tree, mut changed, plan) = match unannotated(text, tree, &plan, &parse) {
        Ok(done) => (done.0, done.1, done.2, plan),
        Err(tree) => (text.to_owned(), tree, Vec::new(), Plan::default()),
    };
    if !has_error(&tree) {
        return Some(tree);
    }
    let Some(repaired) = separated(&repaired_text) else {
        return Some(tree);
    };
    let Some(mut fixed) = parse(&repaired) else {
        return Some(tree);
    };
    if !plan.parts.is_empty() && place(&mut fixed, &plan.parts).is_none() {
        return Some(tree);
    }
    if error_bytes(&fixed) >= error_bytes(&tree) {
        return Some(tree);
    }
    changed.extend(changed_places(&repaired_text, &repaired));
    restore(&mut fixed, text, &changed);
    Some(fixed)
}

/// The keywords of a declaration that the grammar never reads as a name. An
/// `identifier` with one of these words inside an annotated expression is a
/// declaration that the grammar misread (`@Foo enum class E`: `class` is an
/// identifier, and the declaration becomes an infix expression).
const HARD_KEYWORDS: &[&str] = &[
    "class",
    "interface",
    "object",
    "fun",
    "val",
    "var",
    "typealias",
];

/// One misread declaration: the position where its declaration starts, and
/// the annotations of the annotated expressions above the misread word.
struct Misread<'a> {
    target: Position,
    annotations: Vec<&'a Syn>,
}

/// The misread declarations of `tree` (see [`HARD_KEYWORDS`]).
fn misread(tree: &Syn) -> Vec<Misread<'_>> {
    let mut found = Vec::new();
    collect_misread(tree, &mut Vec::new(), &mut found);
    found
}

fn collect_misread<'a>(node: &'a Syn, open: &mut Vec<&'a Syn>, found: &mut Vec<Misread<'a>>) {
    if node.kind == "identifier"
        && HARD_KEYWORDS.contains(&node.text.as_str())
        && let Some(innermost) = open.last()
        && let Some(declaration) = innermost.children.last()
    {
        found.push(Misread {
            target: declaration.start,
            annotations: open
                .iter()
                .flat_map(|outer| outer.children.iter())
                .filter(|child| child.kind == "annotation")
                .collect(),
        });
        return;
    }
    let annotated = node.kind == "annotated_expression";
    if annotated {
        open.push(node);
    }
    for child in &node.children {
        collect_misread(child, open, found);
    }
    if annotated {
        open.pop();
    }
}

/// The annotations of the misread declarations of one tree: the spans to write
/// over, and each annotation node with the position of the declaration it
/// goes before.
#[derive(Default)]
struct Plan {
    spans: Vec<(Position, Position)>,
    parts: Vec<(Position, Syn)>,
}

impl Plan {
    fn of(tree: &Syn) -> Plan {
        let mut plan = Plan::default();
        for found in misread(tree) {
            for annotation in found.annotations {
                if plan.spans.iter().any(|(start, _)| *start == annotation.start) {
                    continue;
                }
                plan.spans.push((annotation.start, annotation.end));
                plan.parts.push((found.target, annotation.clone()));
            }
        }
        plan
    }
}

/// Repair R1: the annotations of a misread declaration are written over with
/// spaces (each character as many spaces as it has UTF-16 units, line breaks
/// kept), so the declaration parses as written. The annotation nodes are then
/// put back as siblings just before the declaration (see [`place`]). Returns
/// the blanked text, the tree and the changed places; `Err` gives `tree` back
/// when there is nothing to do, or when the repair does not parse or does not
/// find a place for each annotation. The repair is kept whatever `ERROR` nodes
/// the blanked text has: the `;` repair comes after it.
fn unannotated(
    text: &str,
    tree: Syn,
    plan: &Plan,
    parse: &impl Fn(&str) -> Option<Syn>,
) -> Result<(String, Syn, Vec<Position>), Syn> {
    if plan.parts.is_empty() {
        return Err(tree);
    }
    let Some(blanked) = blanked(text, &plan.spans) else {
        return Err(tree);
    };
    let Some(mut fixed) = parse(&blanked) else {
        return Err(tree);
    };
    if place(&mut fixed, &plan.parts).is_none() {
        return Err(tree);
    }
    let changed: Vec<Position> = plan.spans.iter().map(|(start, _)| *start).collect();
    restore(&mut fixed, text, &changed);
    Ok((blanked, fixed, changed))
}

/// Puts each annotation of `parts` before its declaration in `tree`. `None`
/// when a declaration is not found.
fn place(tree: &mut Syn, parts: &[(Position, Syn)]) -> Option<()> {
    for (target, part) in parts {
        insert_before(tree, *target, part.clone())?;
    }
    Some(())
}

/// `text` with the bytes of each span written over with spaces: a character
/// becomes as many spaces as it has UTF-16 units, and a line break stays.
/// `None` when a position is not in the text.
fn blanked(text: &str, spans: &[(Position, Position)]) -> Option<String> {
    let ranges: Vec<(usize, usize)> = spans
        .iter()
        .map(|(start, end)| Some((offset_of(text, *start)?, offset_of(text, *end)?)))
        .collect::<Option<_>>()?;
    let mut written = String::with_capacity(text.len());
    for (at, character) in text.char_indices() {
        let inside = ranges.iter().any(|(start, end)| *start <= at && at < *end);
        if inside && character != '\n' {
            written.extend(std::iter::repeat_n(' ', character.len_utf16()));
        } else {
            written.push(character);
        }
    }
    Some(written)
}

/// Puts `part` as a sibling just before the first node that starts at
/// `target` (the outermost one), after the siblings that start before `part`.
/// `None` when no node starts at `target`.
fn insert_before(node: &mut Syn, target: Position, part: Syn) -> Option<()> {
    if let Some(at) = node.children.iter().position(|child| child.start == target) {
        let before = node.children[..at]
            .iter()
            .position(|child| child.start > part.start)
            .unwrap_or(at);
        node.children.insert(before, part);
        return Some(());
    }
    let child = node
        .children
        .iter_mut()
        .find(|child| child.start <= target && target < child.end)?;
    insert_before(child, target, part)
}

/// Whether a node or one below it is an `ERROR` node.
fn has_error(tree: &Syn) -> bool {
    tree.kind == "ERROR" || tree.children.iter().any(has_error)
}

/// The bytes of the file that the outermost `ERROR` nodes cover.
fn error_bytes(tree: &Syn) -> usize {
    if tree.kind == "ERROR" {
        return tree.text.len();
    }
    tree.children.iter().map(error_bytes).sum()
}

/// `text` with a `;` after each token before a `}` that is on the same line
/// and is not `{`, `;`, `,` or `->`, when the byte after that token is a space
/// or a tab. `None` when nothing changes or the tokens are not read.
fn separated(text: &str) -> Option<String> {
    let tokens = super::errors::tokens(text)?;
    let bytes = text.as_bytes();
    let mut written = bytes.to_vec();
    let mut changed = false;
    for pair in tokens.windows(2) {
        let (before, close) = (&pair[0], &pair[1]);
        if &text[close.start..close.end] != "}" || close.after_newline {
            continue;
        }
        let earlier = &text[before.start..before.end];
        if matches!(earlier, "{" | ";" | "," | "->") {
            continue;
        }
        if matches!(bytes.get(before.end), Some(b' ' | b'\t')) {
            written[before.end] = b';';
            changed = true;
        }
    }
    if !changed {
        return None;
    }
    String::from_utf8(written).ok()
}

/// The places (line and UTF-16 column) where `repaired` differs from `text`.
/// Both texts have the same length line by line.
fn changed_places(text: &str, repaired: &str) -> Vec<Position> {
    let mut places = Vec::new();
    for (line, (before, after)) in text.split('\n').zip(repaired.split('\n')).enumerate() {
        if before == after {
            continue;
        }
        for (at, (left, right)) in before.bytes().zip(after.bytes()).enumerate() {
            if left != right {
                places.push(Position {
                    line: line as u32,
                    column: before[..at].encode_utf16().count() as u32,
                });
            }
        }
    }
    places
}

/// Reads the text of each node that holds a changed place from `text`, the
/// file as written.
fn restore(node: &mut Syn, text: &str, changed: &[Position]) {
    if changed
        .iter()
        .any(|place| node.start <= *place && *place < node.end)
        && let (Some(start), Some(end)) = (offset_of(text, node.start), offset_of(text, node.end))
        && let Some(written) = text.get(start..end)
    {
        node.text = written.to_owned();
    }
    for child in &mut node.children {
        restore(child, text, changed);
    }
}

#[cfg(test)]
mod tests {
    use super::{has_error, separated};
    use crate::parser::kotlin::placed_tree;
    use crate::parser::{Position, Syn};

    fn child<'a>(tree: &'a Syn, kind: &str) -> &'a Syn {
        tree.children
            .iter()
            .find(|child| child.kind == kind)
            .expect("a child of that kind")
    }

    fn at(line: u32, column: u32) -> Position {
        Position { line, column }
    }

    #[test]
    fn an_annotated_misread_class_has_no_error_and_its_annotation_is_a_sibling() {
        let tree = placed_tree("@Foo enum class E { A }").expect("parsed");
        assert!(!has_error(&tree));
        let annotation = child(&tree, "annotation");
        assert_eq!(annotation.text, "@Foo");
        assert_eq!(annotation.start, at(0, 0));
        let class = child(&tree, "class_declaration");
        assert_eq!(class.start, at(0, 5));
        assert_eq!(class.text, "enum class E { A }");
    }

    #[test]
    fn a_non_ascii_annotation_argument_keeps_the_declaration_position() {
        let tree = placed_tree("@Foo(\"\u{e9}\") enum class E { A }").expect("parsed");
        assert!(!has_error(&tree));
        let class = child(&tree, "class_declaration");
        assert_eq!(class.start, at(0, 10));
        assert_eq!(class.text, "enum class E { A }");
        assert_eq!(child(&tree, "annotation").text, "@Foo(\"\u{e9}\")");
    }

    #[test]
    fn a_real_annotated_infix_expression_is_not_changed() {
        let tree = placed_tree("@Suppress(\"x\") a to b").expect("parsed");
        assert!(child(&tree, "annotated_expression").children.len() >= 2);
    }

    #[test]
    fn a_one_line_companion_has_no_error_after_the_repair() {
        let tree = placed_tree("interface Maker { companion object { fun build() {} } }")
            .expect("parsed");
        assert!(!has_error(&tree));
    }

    #[test]
    fn a_repaired_property_keeps_its_text_as_written() {
        let tree = placed_tree("class A { val x = 1 }").expect("parsed");
        let property = tree
            .walk()
            .into_iter()
            .find(|node| node.kind == "property_declaration")
            .expect("a property");
        assert_eq!(property.text, "val x = 1");
    }

    #[test]
    fn a_same_line_brace_after_a_member_gets_a_semicolon_in_place() {
        let text = "interface Maker { companion object { fun build() {} } }";
        let repaired = separated(text).expect("a repair");
        assert_eq!(repaired.len(), text.len());
        assert_eq!(repaired, "interface Maker { companion object { fun build() {};};}");
    }

    #[test]
    fn a_brace_after_an_empty_body_or_a_separator_is_left_alone() {
        assert_eq!(separated("class A { }"), None);
        assert_eq!(separated("class A { fun f() {}; }"), None);
        assert_eq!(separated("class A {\n  val x = 1\n}\n"), None);
        assert_eq!(separated("f { a, -> }"), None);
    }

    #[test]
    fn a_brace_in_a_string_template_or_a_comment_is_not_changed() {
        assert_eq!(separated("val s = \"${x}\""), None);
        assert_eq!(separated("val s = 1 // }\n"), None);
    }

    #[test]
    fn a_brace_after_a_tab_gets_the_semicolon_too() {
        let repaired = separated("class A {\tfun f() = 1\t}").expect("a repair");
        assert_eq!(repaired, "class A {\tfun f() = 1;}");
    }
}
