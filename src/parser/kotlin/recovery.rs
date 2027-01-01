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
//! Two members on one line (`class C { val x = 1 fun f() {} }`) are a second
//! root cause: the grammar reads the keyword of the second member as the name
//! of an infix function. The same `;` is written before that keyword, and the
//! text is parsed again (see [`split_infix`]). A second member that starts
//! with a modifier word or an annotation (`class C { val x = 1 private val y
//! = 2 }`) is a third one: the grammar has no rule for a modifier after an
//! expression, so the `ERROR` node starts there. The `;` goes before the
//! modifier run too (see [`split_modifiers`]), and is kept only when it lowers
//! the `ERROR` bytes.
//!
//! A file whose tree has no `ERROR` node is never repaired. A repair is kept
//! only when its `ERROR` nodes cover fewer bytes than before. The text of
//! each node that holds a repaired place is read from the file as written, so
//! a property's range does not end at the added `;`.

use crate::parser::treesitter::offset_of;
use crate::parser::{Position, Syn};

/// The tree of `text` with its misread declarations and its repairs; `parse`
/// reads a text into a tree. The repairs run in this order: the annotated
/// declarations ([`unannotated`]), the members on one line ([`split_infix`]),
/// the object without a body ([`objectless`]), then the `;` before a `}`. Each
/// repair works on the text and the tree of the one before it. The tree that
/// comes out has the positions and the text of `text`, so every node reads as
/// written.
pub fn recovered(text: &str, parse: impl Fn(&str) -> Option<Syn>) -> Option<Syn> {
    let tree = parse(text)?;
    let plan = Plan::of(&tree);
    let erroneous = has_error(&tree);
    if !erroneous && plan.parts.is_empty() && plan.keywords.is_empty() {
        return Some(tree);
    }
    let mut changed: Vec<Position> = Vec::new();
    // `tree` has the positions of `text` (the repairs keep them, see `back`).
    // `current` is the text that `tree` was read from, and `inserts` the
    // places where `current` has ` {}` that `text` does not have.
    let (mut current, mut tree, plan) = match unannotated(text, tree, &plan, &parse) {
        Ok((blanked_text, fixed, spans)) => {
            changed.extend(spans);
            (blanked_text, fixed, plan)
        }
        Err(tree) => {
            let keywords = plan.keywords.clone();
            (text.to_owned(), tree, Plan { keywords, ..Plan::default() })
        }
    };
    if !plan.keywords.is_empty() {
        let (written, fixed, places) = split_infix(&current, tree, &plan, &parse);
        changed.extend(places);
        current = written;
        tree = fixed;
    }
    if erroneous {
        let (written, fixed, places) = split_modifiers(&current, tree, &plan, &parse);
        changed.extend(places);
        current = written;
        tree = fixed;
    }
    let mut inserts: Vec<Position> = Vec::new();
    if has_error(&tree)
        && let Some((written, fixed, added)) = objectless(&current, &tree, &plan, &parse)
    {
        changed.extend(added.iter().map(|at| back(*at, &added)));
        current = written;
        tree = fixed;
        inserts = added;
    }
    if has_error(&tree)
        && let Some(repaired) = separated(&current)
        && let Some(mut fixed) = parse(&repaired)
    {
        map_tree(&mut fixed, &inserts);
        if (plan.parts.is_empty() || place(&mut fixed, &plan.parts).is_some())
            && error_bytes(&fixed) < error_bytes(&tree)
        {
            changed.extend(
                changed_places(&current, &repaired)
                    .into_iter()
                    .map(|at| back(at, &inserts)),
            );
            tree = fixed;
        }
    }
    restore(&mut tree, text, &changed);
    Some(tree)
}

/// The column that ` {}` adds to a line.
const INSERTED_UNITS: u32 = 3;

/// Repair R2: a `object : A` with no body, which the grammar reads as an
/// expression that takes in the next declaration. ` {}` is put after the
/// supertype list of each such object, where the list has no body. The text
/// with the inserts is parsed again and is kept only when its `ERROR` nodes
/// cover fewer bytes. Returns the written text, the tree with the positions
/// of `text` (and the annotations of `plan` in place) and the inserts, each
/// at its position in the written text.
fn objectless(
    text: &str,
    tree: &Syn,
    plan: &Plan,
    parse: &impl Fn(&str) -> Option<Syn>,
) -> Option<(String, Syn, Vec<Position>)> {
    let tokens = super::errors::tokens(text)?;
    let word = |index: usize| &text[tokens[index].start..tokens[index].end];
    // Each end of a supertype list, and the start of the token after it when
    // a line break ends the list (the Kotlin LSP ends the object there).
    let mut ends: Vec<(usize, Option<usize>)> = Vec::new();
    for index in 0..tokens.len() {
        if index + 1 >= tokens.len() || word(index) != "object" || word(index + 1) != ":" {
            continue;
        }
        if index > 0 && word(index - 1) == "companion" {
            continue;
        }
        if let Some(last) = supertypes_end(text, &tokens, index + 2) {
            let next = tokens
                .get(last + 1)
                .filter(|token| token.after_newline)
                .map(|token| token.start);
            ends.push((tokens[last].end, next));
        }
    }
    if ends.is_empty() {
        return None;
    }
    let mut written = String::with_capacity(text.len() + INSERTED_UNITS as usize * ends.len());
    let mut inserts: Vec<Position> = Vec::new();
    let mut stretches: Vec<(Position, Position)> = Vec::new();
    let mut from = 0;
    for (end, next) in ends {
        let at = position_at(text, end);
        let before = inserts.iter().filter(|insert| insert.line == at.line).count() as u32;
        inserts.push(Position {
            line: at.line,
            column: at.column + INSERTED_UNITS * before,
        });
        if let Some(next) = next {
            stretches.push((at, position_at(text, next)));
        }
        written.push_str(&text[from..end]);
        written.push_str(" {}");
        from = end;
    }
    written.push_str(&text[from..]);
    let parsed = parse(&written)?;
    if error_bytes(&parsed) >= error_bytes(tree) {
        return None;
    }
    let mut fixed = parsed;
    map_tree(&mut fixed, &inserts);
    stretch_tree(&mut fixed, &stretches);
    if !plan.parts.is_empty() {
        place(&mut fixed, &plan.parts)?;
    }
    Some((written, fixed, inserts))
}

/// The last token of the supertype list that starts at `first` (the token
/// after the `:` of an object), or `None` when a body `{` at bracket depth 0
/// follows the list, so that nothing needs repair. The list ends before a
/// closing bracket it did not open, before a `;`, and at a token after a line
/// break, unless the token before the break is `,`, `:`, `<`, `.` or `by`, or
/// the token after it is `,`, `.`, `{` or `by`.
fn supertypes_end(text: &str, tokens: &[super::errors::Token], first: usize) -> Option<usize> {
    let word = |index: usize| &text[tokens[index].start..tokens[index].end];
    let mut depth = 0usize;
    let mut last = None;
    for (index, token) in tokens.iter().enumerate().skip(first) {
        let current = word(index);
        if index > first && token.after_newline {
            let before = word(index - 1);
            let continued = matches!(before, "," | ":" | "<" | "." | "by")
                || matches!(current, "," | "." | "{" | "by");
            if !continued {
                break;
            }
        }
        match current {
            "{" if depth == 0 => return None,
            "(" | "<" | "[" | "{" => depth += 1,
            ")" | ">" | "]" | "}" if depth == 0 => break,
            ")" | ">" | "]" | "}" => depth -= 1,
            ";" => break,
            _ => {}
        }
        last = Some(index);
    }
    last
}

/// The position of a byte offset: its line and its column in UTF-16 units.
fn position_at(text: &str, byte: usize) -> Position {
    let before = &text[..byte];
    let line_start = before.rfind('\n').map_or(0, |at| at + 1);
    Position {
        line: before.matches('\n').count() as u32,
        column: before[line_start..].encode_utf16().count() as u32,
    }
}

/// The position in `text` of a place in the text written with `inserts` (each
/// at its position in the written text, in order). Every insert removes
/// `INSERTED_UNITS` columns again; a place inside an insert moves to its start.
fn back(mut at: Position, inserts: &[Position]) -> Position {
    for insert in inserts.iter().rev() {
        if at.line != insert.line {
            continue;
        }
        if at.column >= insert.column + INSERTED_UNITS {
            at.column -= INSERTED_UNITS;
        } else if at.column > insert.column {
            at.column = insert.column;
        }
    }
    at
}

/// Moves the end of each node that ends at a `stretch` start to the stretch's
/// end, so an object that a line break ends reaches the next token. The
/// supertype list keeps its end: the name of the object is the list as written.
fn stretch_tree(node: &mut Syn, stretches: &[(Position, Position)]) {
    if node.kind == "delegation_specifiers" {
        return;
    }
    if let Some((_, next)) = stretches.iter().find(|(at, _)| *at == node.end) {
        node.end = *next;
    }
    for child in &mut node.children {
        stretch_tree(child, stretches);
    }
}

/// Moves every node position of `node` back over `inserts` (see [`back`]).
fn map_tree(node: &mut Syn, inserts: &[Position]) {
    if inserts.is_empty() {
        return;
    }
    node.start = back(node.start, inserts);
    node.end = back(node.end, inserts);
    for child in &mut node.children {
        map_tree(child, inserts);
    }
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

/// The misread declarations of `tree` (see [`HARD_KEYWORDS`]), and the start of
/// each keyword that reads as the name of an infix function between two
/// members on one line.
fn misread(tree: &Syn) -> (Vec<Misread<'_>>, Vec<Position>) {
    let mut found = Vec::new();
    let mut keywords = Vec::new();
    collect_misread(tree, &mut Vec::new(), &mut found, &mut keywords);
    (found, keywords)
}

fn collect_misread<'a>(
    node: &'a Syn,
    open: &mut Vec<&'a Syn>,
    found: &mut Vec<Misread<'a>>,
    keywords: &mut Vec<Position>,
) {
    // Outside an annotated expression (repair R1 handles those), a keyword as
    // the second child of an infix expression is a member the grammar took
    // in: `val x = 1 fun f() {}` reads `fun` as the name of an infix function.
    if node.kind == "infix_expression"
        && open.is_empty()
        && let Some(name) = node.children.get(1)
        && name.kind == "identifier"
        && HARD_KEYWORDS.contains(&name.text.as_str())
    {
        keywords.push(name.start);
    }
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
        collect_misread(child, open, found, keywords);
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
    /// The keywords that read as infix names (see [`split_infix`]).
    keywords: Vec<Position>,
}

impl Plan {
    fn of(tree: &Syn) -> Plan {
        let mut plan = Plan::default();
        let (found_all, keywords) = misread(tree);
        plan.keywords = keywords;
        for found in found_all {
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

/// The most rounds of [`split_infix`]: a member can show only after the one
/// before it is split.
const MAX_INFIX_ROUNDS: usize = 8;

/// Repair R3: a `;` is written over the space or tab just before each keyword
/// that reads as an infix name (`val x = 1 fun f() {}`), so the next member
/// starts as a declaration. The keyword is never an infix name, so the `;`
/// stays valid Kotlin (the separator between members is optional). The text
/// keeps its length, so every position stays. A place with another byte before
/// the keyword is skipped. Each round parses the text again and looks for the
/// keywords of the new tree, up to [`MAX_INFIX_ROUNDS`]. Returns the written
/// text, the tree and the changed places, in the positions of `text`.
fn split_infix(
    text: &str,
    tree: Syn,
    plan: &Plan,
    parse: &impl Fn(&str) -> Option<Syn>,
) -> (String, Syn, Vec<Position>) {
    split_before(text, tree, plan, parse, |_, tree| misread(tree).1, |_, _| true)
}

/// Repair R3b: the same `;` for a member that starts with a modifier word or
/// an annotation, after an expression on the same line (see
/// [`modifier_starts`]). Only a `;` that lowers the `ERROR` bytes is kept.
fn split_modifiers(
    text: &str,
    tree: Syn,
    plan: &Plan,
    parse: &impl Fn(&str) -> Option<Syn>,
) -> (String, Syn, Vec<Position>) {
    split_before(
        text,
        tree,
        plan,
        parse,
        |text, _| modifier_starts(text),
        |old, new| error_bytes(new) < error_bytes(old),
    )
}

/// The rounds of the `;` repairs: `candidates` gives the start of each member
/// to split from the text and its tree, and `accept` tells whether the parse
/// of a round (the old tree, the new tree) is kept.
fn split_before(
    text: &str,
    tree: Syn,
    plan: &Plan,
    parse: &impl Fn(&str) -> Option<Syn>,
    candidates: impl Fn(&str, &Syn) -> Vec<Position>,
    accept: impl Fn(&Syn, &Syn) -> bool,
) -> (String, Syn, Vec<Position>) {
    let mut current = text.to_owned();
    let mut tree = tree;
    let mut changed: Vec<Position> = Vec::new();
    for _ in 0..MAX_INFIX_ROUNDS {
        let mut bytes = current.as_bytes().to_vec();
        let mut round: Vec<Position> = Vec::new();
        for keyword in candidates(&current, &tree) {
            let Some(at) = offset_of(&current, keyword) else {
                continue;
            };
            if at == 0 || !matches!(bytes[at - 1], b' ' | b'\t') {
                continue;
            }
            bytes[at - 1] = b';';
            round.push(Position {
                line: keyword.line,
                column: keyword.column - 1,
            });
        }
        if round.is_empty() {
            break;
        }
        let Ok(written) = String::from_utf8(bytes) else {
            break;
        };
        let Some(mut fixed) = parse(&written) else {
            break;
        };
        if !plan.parts.is_empty() && place(&mut fixed, &plan.parts).is_none() {
            break;
        }
        if !accept(&tree, &fixed) {
            break;
        }
        changed.extend(round);
        current = written;
        tree = fixed;
    }
    (current, tree, changed)
}

/// The modifier words of the grammar (`modifiers` in tree-sitter-kotlin-ng
/// 1.1.0, `grammar.js`): class, function, property, visibility, inheritance,
/// member, parameter and platform modifiers. `companion` is not one of them.
const MODIFIER_WORDS: &[&str] = &[
    "enum",
    "sealed",
    "annotation",
    "data",
    "inner",
    "value",
    "tailrec",
    "operator",
    "infix",
    "inline",
    "external",
    "suspend",
    "const",
    "public",
    "private",
    "protected",
    "internal",
    "abstract",
    "final",
    "open",
    "override",
    "lateinit",
    "vararg",
    "noinline",
    "crossinline",
    "expect",
    "actual",
];

/// The starts of members that the grammar reads as part of the member before
/// them on one line: a run of modifier words and annotations after the end of
/// an expression, with a space before it, and the keyword of a declaration
/// right after the run (`class C { val x = 1 private val y = 2 }`). The
/// start is the first word of the run, so the `;` goes over the space before
/// it. `fun` and `object` count only with a name after them, because `fun (`
/// and `object :` start an expression. A modifier word used as a name has no
/// declaration keyword after it (`val a = b infix c`), so it is no start.
///
/// Kotlin LSP drops the second member in this case. javak keeps it, so each
/// member has its own range (a justified difference, see issue 224).
fn modifier_starts(text: &str) -> Vec<Position> {
    let Some(tokens) = super::errors::tokens(text) else {
        return Vec::new();
    };
    let word = |index: usize| &text[tokens[index].start..tokens[index].end];
    let mut starts = Vec::new();
    let mut index = 1;
    while index < tokens.len() {
        let current = word(index);
        let begins = (current == "@" || MODIFIER_WORDS.contains(&current))
            && !tokens[index].after_newline
            && follows_expression(text, &tokens[index - 1], &tokens[index]);
        if begins && let Some(keyword) = declaration_keyword(text, &tokens, index) {
            starts.push(position_at(text, tokens[index].start));
            index = keyword;
        } else {
            index += 1;
        }
    }
    starts
}

/// Whether `next` starts on the line of `before`, with only spaces or tabs
/// between them, and `before` ends an expression (a name, a number, a closing
/// bracket or a string).
fn follows_expression(text: &str, before: &super::errors::Token, next: &super::errors::Token) -> bool {
    let between = &text[before.end..next.start];
    if between.is_empty() || !between.bytes().all(|byte| matches!(byte, b' ' | b'\t')) {
        return false;
    }
    let last = text.as_bytes()[before.end - 1];
    last.is_ascii_alphanumeric()
        || last >= 0x80
        || matches!(last, b'_' | b')' | b']' | b'}' | b'"' | b'\'')
}

/// The index of the declaration keyword that ends the run of modifiers and
/// annotations starting at `from`, when it is on the same line. `None` when
/// the run is not followed by a declaration.
fn declaration_keyword(
    text: &str,
    tokens: &[super::errors::Token],
    from: usize,
) -> Option<usize> {
    let word = |index: usize| &text[tokens[index].start..tokens[index].end];
    let is_name = |name: &str| {
        name.bytes().next().is_some_and(|byte| {
            byte.is_ascii_alphabetic() || matches!(byte, b'_' | b'`') || byte >= 0x80
        })
    };
    let mut index = from;
    while index < tokens.len() {
        if word(index) == "@" {
            // An annotation: `@`, a name with `.` parts, and optional arguments.
            let mut at = index + 1;
            if at >= tokens.len() || !is_name(word(at)) {
                return None;
            }
            at += 1;
            while at + 1 < tokens.len() && word(at) == "." && is_name(word(at + 1)) {
                at += 2;
            }
            if at < tokens.len() && word(at) == "(" && !tokens[at].after_newline {
                let mut depth = 0usize;
                loop {
                    if at >= tokens.len() {
                        return None;
                    }
                    match word(at) {
                        "(" => depth += 1,
                        ")" => {
                            depth -= 1;
                            if depth == 0 {
                                at += 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                    at += 1;
                }
            }
            index = at;
        } else if MODIFIER_WORDS.contains(&word(index))
            && (index == from || !tokens[index].after_newline)
        {
            index += 1;
        } else {
            break;
        }
    }
    if index == from || index >= tokens.len() || tokens[index].after_newline {
        return None;
    }
    let keyword = word(index);
    let keyword_ok = match keyword {
        "val" | "var" | "class" | "interface" | "typealias" => true,
        "fun" | "object" => index + 1 < tokens.len() && is_name(word(index + 1)),
        _ => false,
    };
    keyword_ok.then_some(index)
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
        .any(|place| node.start <= *place && *place <= node.end)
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
    use super::{has_error, modifier_starts, separated};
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

    #[test]
    fn members_on_one_line_have_no_error_after_the_repair() {
        for text in [
            "class C { val x = 1 fun f() {} }",
            "class C { val x = 1 val y = 2 }",
            "class C { val x = 1 val y = 2 val z = 3 }",
            "class C { fun f() = 1 fun g() = 2 }",
        ] {
            let tree = placed_tree(text).expect("parsed");
            assert!(!has_error(&tree), "{text}");
        }
    }

    #[test]
    fn members_on_one_line_keep_the_text_of_each_member_as_written() {
        let tree = placed_tree("class C { val x = 1 val y = 2 val z = 3 }").expect("parsed");
        let texts: Vec<&str> = tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "property_declaration")
            .map(|node| node.text.as_str())
            .collect();
        assert_eq!(texts, ["val x = 1", "val y = 2", "val z = 3"]);
    }

    #[test]
    fn an_infix_call_with_an_ordinary_name_is_not_changed() {
        let tree = placed_tree("val k = a to X::class.java").expect("parsed");
        let property = child(&tree, "property_declaration");
        assert_eq!(property.text, "val k = a to X::class.java");
        let tree = placed_tree("val k = a to b").expect("parsed");
        assert_eq!(child(&tree, "property_declaration").text, "val k = a to b");
    }

    #[test]
    fn an_object_without_a_body_has_no_error_and_keeps_its_positions() {
        let tree = placed_tree("val a = object : A\nfun after(): Int = 2").expect("parsed");
        assert!(!has_error(&tree));
        let function = child(&tree, "function_declaration");
        assert_eq!(function.start, at(1, 0));
        assert_eq!(function.text, "fun after(): Int = 2");
        let property = child(&tree, "property_declaration");
        assert_eq!(property.end, at(1, 0));
    }

    /// The declarations of a tree in source order: kind, start, end and text.
    fn declarations(tree: &Syn) -> Vec<(String, Position, Position, String)> {
        tree.walk()
            .into_iter()
            .filter(|node| {
                matches!(
                    node.kind.as_str(),
                    "function_declaration" | "property_declaration" | "class_declaration"
                )
            })
            .map(|node| (node.kind.clone(), node.start, node.end, node.text.clone()))
            .collect()
    }

    #[test]
    fn a_modifier_member_after_a_property_on_one_line_is_split() {
        let tree = placed_tree("class C { val x = 1 private val y = 2 }").expect("parsed");
        assert!(!has_error(&tree));
        let declared = declarations(&tree);
        assert!(declared.contains(&(
            "property_declaration".to_owned(),
            at(0, 10),
            at(0, 19),
            "val x = 1".to_owned(),
        )));
        assert!(declared.contains(&(
            "property_declaration".to_owned(),
            at(0, 20),
            at(0, 37),
            "private val y = 2".to_owned(),
        )));
    }

    #[test]
    fn a_public_function_after_a_property_on_one_line_is_split() {
        let tree = placed_tree("class C { val x = 1 public fun f() {} }").expect("parsed");
        assert!(!has_error(&tree));
        let function = declarations(&tree)
            .into_iter()
            .find(|(kind, ..)| kind == "function_declaration")
            .expect("a function");
        assert_eq!(function.1, at(0, 20));
        assert_eq!(function.3, "public fun f() {}");
    }

    #[test]
    fn a_modifier_member_with_an_annotation_is_split_and_keeps_the_annotation() {
        let tree = placed_tree("class C { val x = 1 @Foo private val y = 2 }").expect("parsed");
        assert!(!has_error(&tree));
        let property = declarations(&tree)
            .into_iter()
            .find(|(kind, start, ..)| kind == "property_declaration" && *start == at(0, 20))
            .expect("a property from the annotation");
        assert_eq!(property.3, "@Foo private val y = 2");
    }

    #[test]
    fn the_same_modifier_split_works_at_the_top_level_and_for_each_modifier() {
        for word in [
            "private",
            "public",
            "protected",
            "internal",
            "override",
            "open",
            "abstract",
            "final",
            "const",
            "lateinit",
            "data",
            "sealed",
            "inline",
            "suspend",
            "operator",
            "infix",
            "external",
            "vararg",
            "annotation",
        ] {
            for text in [
                format!("class C {{ val x = 1 {word} val y = 2 }}"),
                format!("class C {{ val x = 1 {word} fun f() {{}} }}"),
                format!("val x = 1 {word} val y = 2"),
            ] {
                let tree = placed_tree(&text).expect("parsed");
                assert!(!has_error(&tree), "{text}");
            }
        }
    }

    #[test]
    fn the_target_text_keeps_every_member_of_the_class_and_the_function_after_it() {
        let text = "fun first() {}\nclass C { val x = 1 private val y = 2 }\nfun after() {}";
        let tree = placed_tree(text).expect("parsed");
        assert!(!has_error(&tree));
        let declared = declarations(&tree);
        let names: Vec<(&str, Position, Position)> = declared
            .iter()
            .map(|(kind, start, end, _)| (kind.as_str(), *start, *end))
            .collect();
        assert_eq!(
            names,
            [
                ("function_declaration", at(0, 0), at(0, 14)),
                ("class_declaration", at(1, 0), at(1, 39)),
                ("property_declaration", at(1, 10), at(1, 19)),
                ("property_declaration", at(1, 20), at(1, 37)),
                ("function_declaration", at(2, 0), at(2, 14)),
            ]
        );
    }

    #[test]
    fn a_modifier_word_used_as_an_infix_name_or_a_name_is_not_a_split_point() {
        assert!(modifier_starts("val a = b infix c").is_empty());
        assert!(modifier_starts("val a = b infix fun(x: Int) = x").is_empty());
        assert!(modifier_starts("val k = a to b").is_empty());
        assert!(modifier_starts("val open = 1 val data = 2").is_empty());
        assert!(modifier_starts("val k = open").is_empty());
    }

    #[test]
    fn a_modifier_split_point_is_the_first_word_of_the_member() {
        assert_eq!(
            modifier_starts("class C { val x = 1 private val y = 2 }"),
            [at(0, 20)]
        );
        assert_eq!(
            modifier_starts("class C { val x = 1 @Foo private val y = 2 }"),
            [at(0, 20)]
        );
    }

    #[test]
    fn a_class_member_after_a_brace_on_one_line_is_not_split_and_keeps_its_range() {
        let tree = placed_tree("class A { fun f() {} private val y = 2 }").expect("parsed");
        assert!(!has_error(&tree));
        let property = declarations(&tree)
            .into_iter()
            .find(|(kind, ..)| kind == "property_declaration")
            .expect("a property");
        assert_eq!(property.1, at(0, 21));
        assert_eq!(property.3, "private val y = 2");
    }
}
