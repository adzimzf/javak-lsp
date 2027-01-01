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

/// The tree of `text` with the same-line `}` repaired where it left an
/// `ERROR` node; `parse` reads a text into a tree.
pub fn recovered(text: &str, parse: impl Fn(&str) -> Option<Syn>) -> Option<Syn> {
    let tree = parse(text)?;
    if !has_error(&tree) {
        return Some(tree);
    }
    let Some(repaired) = separated(text) else {
        return Some(tree);
    };
    let Some(mut fixed) = parse(&repaired) else {
        return Some(tree);
    };
    if error_bytes(&fixed) >= error_bytes(&tree) {
        return Some(tree);
    }
    let changed = changed_places(text, &repaired);
    restore(&mut fixed, text, &changed);
    Some(fixed)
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
