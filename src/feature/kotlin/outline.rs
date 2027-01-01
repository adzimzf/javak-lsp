//! A Kotlin file's `textDocument/documentSymbol` answer, as the Kotlin LSP
//! builds it: a tree of what each declaration holds. A class lists its
//! `val` and `var` constructor parameters, then its primary constructor,
//! then its members. A `fun` in a class is a method, elsewhere a function.
//! A property inside a function is not listed, but an object literal in it
//! is a child of that function. Read off the Kotlin tree as the grammar
//! parses it ([`crate::parser::kotlin::placed_tree`]).

use super::hover::{anonymous_function_types, is_type_node, type_text};
use crate::feature::outline::{Kind, Symbol};
use crate::parser::{Position, Syn};

/// What a node's children are: the top of a file, the body of a type (its
/// members), or the inside of a function, initializer or accessor.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Within {
    File,
    Type,
    Body,
}

/// The Kotlin modifier words (the `modifier` rule of the grammar). Read on a
/// line of its own, the grammar takes one as a name, so it is a leading part of
/// the declaration after it.
const MODIFIER_WORDS: &[&str] = &[
    "abstract", "actual", "annotation", "const", "crossinline", "data", "enum", "expect",
    "external", "final", "infix", "inline", "inner", "internal", "lateinit", "noinline", "open",
    "operator", "override", "private", "protected", "public", "sealed", "suspend", "tailrec",
    "value", "vararg",
];

/// The outline of a Kotlin file's tree.
pub fn kotlin(tree: &Syn) -> Vec<Symbol> {
    let mut symbols = Vec::new();
    scan(tree, Within::File, None, &mut symbols);
    symbols
}

/// The declarations among the children of `parent`, each with the comments
/// that lead it. `owner` is the name of the class whose body or header these
/// children are, which names its constructors.
fn scan(parent: &Syn, within: Within, owner: Option<&str>, out: &mut Vec<Symbol>) {
    // Where the range of the next declaration starts. Set at its first
    // leading part, so that the comments after that part do not move it.
    let mut lead: Option<Position> = None;
    // The comments before this index are the trailing comments of a
    // declaration before them (see `trailing_end`), so they are not read again.
    let mut taken = 0;
    // The annotations and modifier words the grammar read as statements,
    // which belong to the declaration after them (see `leading_parts`).
    let mut pending: Vec<&Syn> = Vec::new();
    for (index, child) in parent.children.iter().enumerate() {
        if index < taken || is_comment(child) {
            continue;
        }
        if let Some(found) = leading_parts(child)
            && leads_declaration(parent, index)
        {
            lead.get_or_insert_with(|| {
                lead_start(parent, index, taken).unwrap_or(child.start)
            });
            pending.extend(found);
            continue;
        }
        let start = lead
            .take()
            .unwrap_or_else(|| lead_start(parent, index, taken).unwrap_or(child.start));
        let annotations = std::mem::take(&mut pending);
        let annotated_deprecated = annotations
            .iter()
            .any(|annotation| annotation_name(annotation) == Some("Deprecated"));
        match child.kind.as_str() {
            "class_declaration" | "object_declaration" => {
                let Some(name) = child.first("identifier") else {
                    continue;
                };
                let (end, next) = trailing_end(parent, index, child.end);
                taken = next;
                let is_enum = has_modifier(child, &annotations, "enum");
                let is_data = has_modifier(child, &annotations, "data");
                let kind = if child.first("interface").is_some() {
                    Kind::Interface
                } else if is_enum {
                    Kind::Enum
                } else if child.kind == "class_declaration" && is_data {
                    Kind::Struct
                } else if child.kind == "object_declaration" {
                    Kind::Object
                } else {
                    Kind::Class
                };
                let mut children = Vec::new();
                scan(child, Within::Type, Some(&name.text), &mut children);
                out.push(Symbol {
                    name: name.text.clone(),
                    detail: None,
                    kind,
                    start,
                    end,
                    selection: (name.start, name.end),
                    deprecated: is_deprecated(child) || annotated_deprecated,
                    children,
                });
            }
            "type_alias" => {
                if let Some(name) = child.first("identifier") {
                    let (end, next) = trailing_end(parent, index, child.end);
                    taken = next;
                    out.push(named(name, Kind::Class, start, end, Vec::new()));
                }
            }
            "companion_object" => {
                let mut children = Vec::new();
                scan(child, Within::Type, None, &mut children);
                let (name, selection) = match child.first("identifier") {
                    Some(name) => (name.text.clone(), (name.start, name.end)),
                    None => ("Companion".to_owned(), (child.start, child.end)),
                };
                let (end, next) = trailing_end(parent, index, child.end);
                taken = next;
                out.push(Symbol {
                    name,
                    detail: None,
                    kind: Kind::Object,
                    start,
                    end,
                    selection,
                    deprecated: false,
                    children,
                });
            }
            "enum_entry" => {
                if let Some(name) = child.first("identifier") {
                    let mut children = Vec::new();
                    scan(child, Within::Type, None, &mut children);
                    let (end, next) =
                        trailing_end(parent, index, ends_with_separator(parent, child.end));
                    taken = next;
                    out.push(Symbol {
                        name: name.text.clone(),
                        detail: None,
                        kind: Kind::EnumMember,
                        start,
                        end,
                        selection: (name.start, name.end),
                        deprecated: is_deprecated(child),
                        children,
                    });
                }
            }
            "function_declaration" => {
                let Some(name) = child.child("name").or_else(|| child.first("identifier")) else {
                    continue;
                };
                let kind = if within == Within::Type {
                    Kind::Method
                } else if has_modifier(child, &annotations, "operator") {
                    Kind::Operator
                } else {
                    Kind::Function
                };
                let (end, next) = trailing_end(parent, index, child.end);
                taken = next;
                let mut children = Vec::new();
                scan(child, Within::Body, None, &mut children);
                out.push(Symbol {
                    name: name.text.clone(),
                    detail: Some(function_detail(child)),
                    kind,
                    start,
                    end,
                    selection: (name.start, name.end),
                    deprecated: is_deprecated(child) || annotated_deprecated,
                    children,
                });
            }
            "property_declaration" => {
                let declaration = child.first("variable_declaration");
                let name = declaration.and_then(|declaration| declaration.first("identifier"));
                let listed = within != Within::Body;
                match name {
                    Some(name) if listed => {
                        let kind = if has_modifier(child, &annotations, "const") {
                            Kind::Constant
                        } else {
                            Kind::Property
                        };
                        let (end, next) =
                            trailing_end(parent, index, ends_with_separator(parent, child.end));
                        taken = next;
                        let mut children = Vec::new();
                        scan(child, Within::Body, None, &mut children);
                        out.push(Symbol {
                            name: name.text.clone(),
                            detail: declaration.and_then(|declaration| {
                                property_detail(child, declaration)
                            }),
                            kind,
                            start,
                            end,
                            selection: (name.start, name.end),
                            deprecated: is_deprecated(child) || annotated_deprecated,
                            children,
                        });
                    }
                    _ => scan(child, Within::Body, None, out),
                }
            }
            "getter" | "setter" => {
                let name = if child.kind == "getter" { "get" } else { "set" };
                let mut children = Vec::new();
                scan(child, Within::Body, None, &mut children);
                out.push(Symbol {
                    name: name.to_owned(),
                    detail: None,
                    kind: Kind::Method,
                    start: child.start,
                    end: child.end,
                    selection: (child.start, child.end),
                    deprecated: false,
                    children,
                });
            }
            "secondary_constructor" => {
                let (end, next) = trailing_end(parent, index, child.end);
                taken = next;
                let mut children = Vec::new();
                scan(child, Within::Body, None, &mut children);
                out.push(Symbol {
                    name: owner.unwrap_or_default().to_owned(),
                    detail: Some(parameter_list(child.first("function_value_parameters"), "parameter")),
                    kind: Kind::Constructor,
                    start,
                    end,
                    selection: (start, end),
                    deprecated: false,
                    children,
                });
            }
            "primary_constructor" => {
                // The `val` and `var` parameters come before the constructor.
                scan(child, within, owner, out);
                out.push(Symbol {
                    name: owner.unwrap_or_default().to_owned(),
                    detail: Some(parameter_list(child.first("class_parameters"), "class_parameter")),
                    kind: Kind::Constructor,
                    start: child.start,
                    end: child.end,
                    selection: (child.start, child.end),
                    deprecated: false,
                    children: Vec::new(),
                });
            }
            "class_parameter" => {
                let is_property =
                    child.first("val").is_some() || child.first("var").is_some();
                if let Some(name) = child.first("identifier").filter(|_| is_property) {
                    let mut symbol = named(name, Kind::Variable, child.start, child.end, Vec::new());
                    symbol.detail = child
                        .children
                        .iter()
                        .find(|part| is_type_node(part))
                        .map(|written| format!(": {}", type_text(written)));
                    out.push(symbol);
                }
            }
            "anonymous_initializer" => {
                let (end, next) = trailing_end(parent, index, child.end);
                taken = next;
                let mut children = Vec::new();
                scan(child, Within::Body, None, &mut children);
                out.push(Symbol {
                    name: "<class initializer>".to_owned(),
                    detail: None,
                    kind: Kind::Constructor,
                    start,
                    end,
                    selection: (start, end),
                    deprecated: false,
                    children,
                });
            }
            "object_literal" => {
                let keyword = child.first("object");
                let mut children = Vec::new();
                scan(child, Within::Type, None, &mut children);
                // The Kotlin LSP names an object by its supertype list as
                // written, with CRLF as LF (`object : A, B<Int>`).
                let name = child.first("delegation_specifiers").map_or_else(
                    || "object".to_owned(),
                    |supertypes| format!("object : {}", supertypes.text.replace("\r\n", "\n")),
                );
                out.push(Symbol {
                    name,
                    detail: None,
                    kind: Kind::Object,
                    start: child.start,
                    end: child.end,
                    selection: keyword.map_or((child.start, child.end), |word| {
                        (word.start, word.end)
                    }),
                    deprecated: false,
                    children,
                });
            }
            "class_body" | "enum_class_body" => scan(child, Within::Type, owner, out),
            // The Kotlin LSP lists nothing in a supertype list, so an object
            // or a function written in one (`Base(object : A {})`) is skipped.
            "delegation_specifiers" => {}
            _ => scan(child, within, owner, out),
        }
    }
}

/// The parts that the grammar reads as statements before a declaration, which
/// belong to that declaration: an `annotation` node, a modifier word that is
/// an `identifier` (`operator` on its own line), or an annotated expression
/// made of those (see [`leading_parts_of_annotated`]). `None` for any other node.
fn leading_parts(node: &Syn) -> Option<Vec<&Syn>> {
    match node.kind.as_str() {
        "annotation" => Some(vec![node]),
        "identifier" => is_modifier_word(&node.text).then(|| vec![node]),
        "annotated_expression" => leading_parts_of_annotated(node),
        _ => None,
    }
}

/// The parts of an annotated expression that the grammar reads as the parts of
/// the declaration after it. Without comments, such a node is one or more
/// `annotation` nodes and then a last node: a parenthesized expression, when
/// the annotation before it has no arguments of its own (`@Foo("x")` is an
/// annotation and then `("x")`), a modifier word (`operator`), or another such
/// node. Any other form is a real expression (`@Suppress("x") (a)`).
fn leading_parts_of_annotated(node: &Syn) -> Option<Vec<&Syn>> {
    let parts: Vec<&Syn> = node
        .children
        .iter()
        .filter(|child| !is_comment(child))
        .collect();
    let (last, before) = parts.split_last()?;
    if before.is_empty() || !before.iter().all(|part| part.kind == "annotation") {
        return None;
    }
    match last.kind.as_str() {
        "parenthesized_expression" => {
            let own_arguments = before.last()?.first("constructor_invocation").is_some();
            (!own_arguments).then(|| before.to_vec())
        }
        "identifier" if is_modifier_word(&last.text) => {
            let mut found = before.to_vec();
            found.push(last);
            Some(found)
        }
        "annotated_expression" => {
            let mut found = before.to_vec();
            found.extend(leading_parts_of_annotated(last)?);
            Some(found)
        }
        _ => None,
    }
}

/// Whether the next sibling after `index` that is not a comment or another
/// leading part is a declaration that takes those parts.
fn leads_declaration(parent: &Syn, index: usize) -> bool {
    parent.children[index + 1..]
        .iter()
        .filter(|sibling| !is_comment(sibling))
        .find(|sibling| leading_parts(sibling).is_none())
        .is_some_and(|sibling| {
            matches!(
                sibling.kind.as_str(),
                "class_declaration"
                    | "object_declaration"
                    | "type_alias"
                    | "function_declaration"
                    | "property_declaration"
            )
        })
}

/// Where the range of the item at `index` starts, from the comments before it.
/// The comments are read back to `taken`, the first comment not taken by the
/// declaration before. A KDoc starts the range (rule C2), blank lines do not
/// matter. Otherwise a plain comment that starts its own line starts it (rule
/// C3), but only up to a blank line. This holds for a local declaration too.
/// `None` when no comment is in the range.
fn lead_start(parent: &Syn, index: usize, taken: usize) -> Option<Position> {
    let children = &parent.children;
    // The comments before the item, nearest first.
    let mut run: Vec<usize> = Vec::new();
    let mut at = index;
    while at > taken && is_comment(&children[at - 1]) {
        at -= 1;
        run.push(at);
    }
    if let Some(&kdoc) = run.iter().find(|&&at| is_kdoc(&children[at])) {
        return Some(children[kdoc].start);
    }
    let mut start = None;
    let mut below = children[index].start;
    for &at in &run {
        let comment = &children[at];
        if below.line.saturating_sub(comment.end.line) >= 2 {
            break;
        }
        let own_line = at == 0 || children[at - 1].end.line < comment.start.line;
        if own_line {
            start = Some(comment.start);
        }
        below = comment.start;
    }
    start
}

/// Where a declaration ends once the comments on its last line are taken
/// (rule C1): each line or block comment after it that starts on the same
/// line, up to a KDoc or a line break. Returns that end, and the index after
/// the last comment taken, so that the next declaration does not take it.
fn trailing_end(parent: &Syn, index: usize, end: Position) -> (Position, usize) {
    let mut end = end;
    let mut next = index + 1;
    for (at, sibling) in parent.children.iter().enumerate().skip(index + 1) {
        // The `,` after an enum entry is a node of its own, so it is passed over.
        if sibling.kind == "," && sibling.start.line == end.line {
            continue;
        }
        if !is_comment(sibling) || is_kdoc(sibling) || sibling.start.line != end.line {
            break;
        }
        end = sibling.end;
        next = at + 1;
    }
    (end, next)
}

/// Whether a comment is a KDoc: it starts with `/**`, and is not `/**/`.
fn is_kdoc(comment: &Syn) -> bool {
    comment.text.starts_with("/**") && comment.text != "/**/"
}

/// A function's detail as the Kotlin LSP writes it: `Receiver.(parameter
/// types): ReturnType`. A receiver is written only when there is one. Where
/// no return type is written, a block body returns `Unit`, and an expression
/// body gives no return type at all (the Kotlin LSP writes `(Int)` for
/// `fun double(value: Int) = value * 2`).
fn function_detail(function: &Syn) -> String {
    let name = function.child("name").or_else(|| function.first("identifier"));
    let receiver = function
        .children
        .iter()
        .take_while(|child| Some(child.start) != name.map(|name| name.start))
        .find(|child| is_type_node(child))
        .map_or_else(String::new, |receiver| format!("{}.", type_text(receiver)));
    let parameters = parameter_list(function.first("function_value_parameters"), "parameter");
    let returns = function
        .children
        .iter()
        .skip_while(|child| child.kind != "function_value_parameters")
        .skip(1)
        .find(|child| is_type_node(child))
        .map(|returned| format!(": {}", type_text(returned)))
        .or_else(|| {
            let expression_body = function
                .first("function_body")
                .is_some_and(|body| body.first("=").is_some());
            (!expression_body).then(|| ": Unit".to_owned())
        })
        .unwrap_or_default();
    format!("{receiver}{parameters}{returns}")
}

/// A property's detail: `Receiver.: Type`, or `: Type` with no receiver. A
/// property with no written type has no detail (the Kotlin LSP gives none),
/// whatever its receiver.
fn property_detail(property: &Syn, declaration: &Syn) -> Option<String> {
    let written = declaration.children.iter().find(|child| is_type_node(child))?;
    let receiver = property
        .children
        .iter()
        .take_while(|child| child.kind != "variable_declaration")
        .find(|child| is_type_node(child))
        .map_or_else(String::new, |receiver| format!("{}.", type_text(receiver)));
    Some(format!("{receiver}: {}", type_text(written)))
}

/// The types of the parameters of `list` (a `function_value_parameters` or
/// `class_parameters`; `kind` is the node of one parameter) in parentheses,
/// as a detail lists them: no names, no defaults, `vararg` kept. A function
/// type keeps its own `(…) -> R`, but not the names its parameters give.
/// A `vararg` modifier is a sibling before its parameter, or inside it.
fn parameter_list(list: Option<&Syn>, kind: &str) -> String {
    let mut types: Vec<String> = Vec::new();
    let mut modified_vararg = false;
    for child in list.into_iter().flat_map(|list| list.children.iter()) {
        if child.kind == "parameter_modifiers" {
            modified_vararg |= has_word(child, "vararg");
            continue;
        }
        if child.kind != kind {
            continue;
        }
        let vararg = std::mem::take(&mut modified_vararg) || has_word(child, "vararg");
        let Some(written) = child.children.iter().find(|part| is_type_node(part)) else {
            continue;
        };
        // The helper reads `name: Type`; the name is cut off again.
        let named = anonymous_function_types(&format!("p: {}", type_text(written)));
        let Some(written) = named.strip_prefix("p: ") else {
            continue;
        };
        types.push(if vararg {
            format!("vararg {written}")
        } else {
            written.to_owned()
        });
    }
    format!("({})", types.join(", "))
}

/// A symbol named by `name`, with no children.
fn named(name: &Syn, kind: Kind, start: Position, end: Position, children: Vec<Symbol>) -> Symbol {
    Symbol {
        name: name.text.clone(),
        detail: None,
        kind,
        start,
        end,
        selection: (name.start, name.end),
        deprecated: false,
        children,
    }
}

/// Where a declaration ends: after the `,` or `;` written right after it.
/// The grammar keeps no node for a `;` after a property, so the text of
/// `parent` is read.
fn ends_with_separator(parent: &Syn, end: Position) -> Position {
    let Some(line) = parent
        .text
        .split('\n')
        .nth(end.line.saturating_sub(parent.start.line) as usize)
    else {
        return end;
    };
    let units: Vec<u16> = line.encode_utf16().collect();
    let base = if end.line == parent.start.line {
        parent.start.column
    } else {
        0
    };
    let mut at = end.column.saturating_sub(base) as usize;
    while let Some(&unit) = units.get(at) {
        match char::from_u32(unit as u32) {
            Some(' ' | '\t' | '\r') => at += 1,
            Some(';' | ',') => {
                return Position {
                    line: end.line,
                    column: base + at as u32 + 1,
                };
            }
            _ => break,
        }
    }
    end
}

fn is_comment(node: &Syn) -> bool {
    matches!(node.kind.as_str(), "line_comment" | "block_comment" | "multiline_comment")
}

/// Whether the modifiers hold a word of this kind (`enum`, `const`).
fn has_word(modifiers: &Syn, kind: &str) -> bool {
    modifiers.walk().iter().any(|word| word.kind == kind)
}

/// Whether a declaration has the modifier word `word`: in its `modifiers`, or
/// as a pending identifier before it (`operator` on a line of its own).
fn has_modifier(declaration: &Syn, pending: &[&Syn], word: &str) -> bool {
    declaration
        .first("modifiers")
        .is_some_and(|modifiers| has_word(modifiers, word))
        || pending
            .iter()
            .any(|part| part.kind == "identifier" && part.text == word)
}

fn is_modifier_word(text: &str) -> bool {
    MODIFIER_WORDS.contains(&text)
}

/// Whether a declaration is annotated `@Deprecated`.
fn is_deprecated(node: &Syn) -> bool {
    node.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .children
            .iter()
            .filter(|child| matches!(child.kind.as_str(), "annotation" | "marker_annotation"))
            .filter_map(annotation_name)
            .any(|name| name == "Deprecated")
    })
}

/// The name an annotation gives: the first identifier it starts with.
fn annotation_name(annotation: &Syn) -> Option<&str> {
    let mut at = annotation;
    loop {
        if at.kind == "identifier" {
            return Some(&at.text);
        }
        at = at.children.iter().find(|child| child.kind != "@")?;
    }
}

#[cfg(test)]
mod tests {
    use super::kotlin;
    use crate::feature::outline::{Kind, Symbol};
    use crate::parser::{Position, kotlin::placed_tree};

    /// The outline of a file in package `p`, whose text follows the package line.
    fn outline(source: &str) -> Vec<Symbol> {
        let tree = placed_tree(&format!("package p\n\n{source}")).expect("parsed");
        kotlin(&tree)
    }

    fn at(line: u32, column: u32) -> Position {
        Position { line, column }
    }

    /// Name, kind and selection start of each symbol, in order.
    fn names(symbols: &[Symbol]) -> Vec<(String, Kind)> {
        symbols
            .iter()
            .map(|symbol| (symbol.name.clone(), symbol.kind))
            .collect()
    }

    #[test]
    fn class_with_no_members_is_a_class_named_by_its_name() {
        let symbols = outline("class Plain");
        assert_eq!(names(&symbols), [("Plain".to_owned(), Kind::Class)]);
        let plain = &symbols[0];
        assert_eq!(plain.start, at(2, 0));
        assert_eq!(plain.end, at(2, 11));
        assert_eq!(plain.selection, (at(2, 6), at(2, 11)));
        assert!(plain.children.is_empty());
        assert!(!plain.deprecated);
    }

    #[test]
    fn primary_constructor_lists_val_parameters_then_itself() {
        let symbols = outline("class Box(val a: Int, var b: String, c: Int)");
        let box_symbol = &symbols[0];
        assert_eq!(
            names(&box_symbol.children),
            [
                ("a".to_owned(), Kind::Variable),
                ("b".to_owned(), Kind::Variable),
                ("Box".to_owned(), Kind::Constructor),
            ]
        );
        let constructor = &box_symbol.children[2];
        assert_eq!(constructor.start, at(2, 9));
        assert_eq!(constructor.end, at(2, 44));
        assert_eq!(constructor.selection, (at(2, 9), at(2, 44)));
        assert_eq!(box_symbol.children[0].start, at(2, 10));
        assert_eq!(box_symbol.children[0].selection, (at(2, 14), at(2, 15)));
    }

    #[test]
    fn annotated_constructor_on_its_own_line_starts_at_the_annotation() {
        let symbols = outline("class Secret\n    @Inject constructor(val a: Int)");
        let secret = &symbols[0];
        assert_eq!(
            names(&secret.children),
            [("a".to_owned(), Kind::Variable), ("Secret".to_owned(), Kind::Constructor)]
        );
        let constructor = &secret.children[1];
        assert_eq!(constructor.start, at(3, 4));
        assert_eq!(constructor.selection, (constructor.start, constructor.end));
    }

    #[test]
    fn member_function_is_a_method_and_local_function_a_function() {
        let symbols = outline("class C {\n    fun m() {\n        fun inner(): Int = 1\n    }\n}\nfun top() {}");
        assert_eq!(
            names(&symbols),
            [("C".to_owned(), Kind::Class), ("top".to_owned(), Kind::Function)]
        );
        let method = &symbols[0].children[0];
        assert_eq!(method.kind, Kind::Method);
        assert_eq!(names(&method.children), [("inner".to_owned(), Kind::Function)]);
    }

    #[test]
    fn property_inside_a_function_is_not_listed_but_its_object_is() {
        let symbols = outline("fun run() {\n    val anonymous = object {\n        val z = 1\n    }\n}");
        let run = &symbols[0];
        assert_eq!(names(&run.children), [("object".to_owned(), Kind::Object)]);
        let object = &run.children[0];
        assert_eq!(object.selection, (at(3, 20), at(3, 26)));
        assert_eq!(names(&object.children), [("z".to_owned(), Kind::Property)]);
    }

    #[test]
    fn kdoc_before_a_declaration_starts_its_range() {
        let symbols = outline("/** A documented class. */ class Documented");
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(symbols[0].selection, (at(2, 33), at(2, 43)));
    }

    #[test]
    fn line_comment_before_a_function_starts_its_range() {
        let symbols = outline("// adds two numbers\nfun add(a: Int): Int = a");
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(symbols[0].selection, (at(3, 4), at(3, 7)));
    }

    #[test]
    fn plain_comment_before_a_blank_line_is_not_in_the_range() {
        let symbols = outline("// note\n\nfun f(): Int = 1");
        assert_eq!(symbols[0].start, at(4, 0));
    }

    #[test]
    fn kdoc_starts_the_range_and_comments_before_it_are_left_out() {
        let symbols = outline("/* one */\n/** Doc. */\nfun f(): Int = 1");
        assert_eq!(symbols[0].start, at(3, 0));
    }

    #[test]
    fn trailing_comment_ends_the_function_and_the_next_one_starts_on_its_line() {
        let symbols = outline("fun a(): Int = 1 // t\nfun b(): Int = 2");
        assert_eq!(symbols[0].end, at(2, 21));
        assert_eq!(symbols[1].start, at(3, 0));
    }

    #[test]
    fn plain_comment_before_a_local_function_starts_its_range() {
        let symbols = outline("fun outer() {\n    // plain\n    fun inner(): Int = 1\n}");
        assert_eq!(symbols[0].children[0].start, at(3, 4));
    }

    #[test]
    fn block_comment_before_a_local_function_starts_its_range() {
        let symbols = outline("fun outer() {\n    /* plain */\n    fun inner(): Int = 1\n}");
        assert_eq!(symbols[0].children[0].start, at(3, 4));
    }

    #[test]
    fn plain_comment_before_a_blank_line_in_a_body_is_not_in_the_range() {
        let symbols = outline("fun outer() {\n    // plain\n\n    fun inner(): Int = 1\n}");
        assert_eq!(symbols[0].children[0].start, at(5, 4));
    }

    #[test]
    fn comment_on_the_brace_line_is_not_in_the_first_member_range() {
        let symbols = outline("class C { // c\n    val x = 1\n}");
        assert_eq!(symbols[0].children[0].start, at(3, 4));
    }

    #[test]
    fn three_properties_on_one_line_are_each_listed_with_their_range() {
        let symbols = outline("class C { val x = 1 val y = 2 val z = 3 }");
        let members: Vec<(&str, Position, Position)> = symbols[0]
            .children
            .iter()
            .map(|member| (member.name.as_str(), member.start, member.end))
            .collect();
        assert_eq!(
            members,
            vec![
                ("x", at(2, 10), at(2, 19)),
                ("y", at(2, 20), at(2, 29)),
                ("z", at(2, 30), at(2, 39)),
            ]
        );
    }

    #[test]
    fn two_functions_on_one_line_are_each_listed_with_their_range() {
        let symbols = outline("class C { fun f() = 1 fun g() = 2 }");
        let members: Vec<(&str, Position, Position)> = symbols[0]
            .children
            .iter()
            .map(|member| (member.name.as_str(), member.start, member.end))
            .collect();
        assert_eq!(
            members,
            vec![("f", at(2, 10), at(2, 21)), ("g", at(2, 22), at(2, 33))]
        );
    }

    #[test]
    fn two_top_level_properties_on_one_line_are_each_listed() {
        let symbols = outline("val x = 1 val y = 2");
        let names: Vec<(&str, Position, Position)> = symbols
            .iter()
            .map(|symbol| (symbol.name.as_str(), symbol.start, symbol.end))
            .collect();
        assert_eq!(
            names,
            vec![("x", at(2, 0), at(2, 9)), ("y", at(2, 10), at(2, 19))]
        );
    }

    #[test]
    fn enum_entries_include_their_comma_and_hold_their_body() {
        let symbols = outline("enum class Op { ADD { override fun apply(): Int = 1 }, SUB }");
        let op = &symbols[0];
        assert_eq!(op.kind, Kind::Enum);
        assert_eq!(
            names(&op.children),
            [("ADD".to_owned(), Kind::EnumMember), ("SUB".to_owned(), Kind::EnumMember)]
        );
        assert_eq!(names(&op.children[0].children), [("apply".to_owned(), Kind::Method)]);
        assert_eq!(op.children[0].end, at(2, 54));
        assert_eq!(op.children[1].end, at(2, 58));
    }

    #[test]
    fn trailing_comment_after_an_enum_entry_comma_is_in_its_range() {
        let symbols = outline("enum class E {\n    A, // trailing\n    B\n}");
        let entries = &symbols[0].children;
        assert_eq!(entries[0].end, at(3, 18));
        assert_eq!(entries[1].start, at(4, 4));
        assert_eq!(entries[1].end, at(4, 5));
    }

    #[test]
    fn enum_entry_with_arguments_and_body_and_comma_ends_after_the_comment() {
        let symbols = outline("enum class E {\n    A(1) { override fun f() = 1 }, /* c */\n    B\n}");
        let entries = &symbols[0].children;
        assert_eq!(entries[0].end, at(3, 42));
        assert_eq!(entries[1].start, at(4, 4));
    }

    #[test]
    fn last_enum_entry_with_semicolon_ends_after_the_semicolon() {
        let symbols = outline("enum class E {\n    A, B;\n    fun f() = 1\n}");
        assert_eq!(
            names(&symbols[0].children),
            [
                ("A".to_owned(), Kind::EnumMember),
                ("B".to_owned(), Kind::EnumMember),
                ("f".to_owned(), Kind::Method),
            ]
        );
        assert_eq!(symbols[0].children[1].end, at(3, 9));
    }

    #[test]
    fn enum_has_no_synthetic_entries() {
        let symbols = outline("enum class Color { RED, GREEN }");
        assert_eq!(symbols[0].children.len(), 2);
    }

    #[test]
    fn unnamed_companion_is_named_companion_with_full_selection() {
        let symbols = outline("class Factory {\n    companion object {\n        fun make(): Factory = Factory()\n    }\n}");
        let companion = &symbols[0].children[0];
        assert_eq!(companion.name, "Companion");
        assert_eq!(companion.start, at(3, 4));
        assert_eq!(companion.kind, Kind::Object);
        assert_eq!(companion.selection, (companion.start, companion.end));
    }

    #[test]
    fn init_block_is_a_class_initializer_with_full_selection() {
        let symbols = outline("class Starter { init { println(\"start\") } }");
        let init = &symbols[0].children[0];
        assert_eq!(init.name, "<class initializer>");
        assert_eq!(init.kind, Kind::Constructor);
        assert_eq!(init.start, at(2, 16));
        assert_eq!(init.selection, (init.start, init.end));
    }

    #[test]
    fn property_accessors_are_methods_under_the_property() {
        let symbols = outline("class Box {\n    var size: Int = 1\n        get() {\n            return field\n        }\n        set(value) {\n            field = value\n        }\n}");
        let size = &symbols[0].children[0];
        assert_eq!(size.kind, Kind::Property);
        assert_eq!(
            names(&size.children),
            [("get".to_owned(), Kind::Method), ("set".to_owned(), Kind::Method)]
        );
        assert_eq!(size.children[0].selection, (size.children[0].start, size.children[0].end));
    }

    #[test]
    fn deprecated_annotation_sets_the_flag() {
        let symbols = outline("@Deprecated(\"old\") class Old");
        assert!(symbols[0].deprecated);
        assert_eq!(symbols[0].start, at(2, 0));
    }

    /// The detail of each symbol of the outline, in order.
    fn details(symbols: &[Symbol]) -> Vec<Option<String>> {
        symbols.iter().map(|symbol| symbol.detail.clone()).collect()
    }

    #[test]
    fn function_detail_lists_parameter_types_and_return_type() {
        let symbols = outline("fun add(a: Int, b: Int): Int = a + b\nfun greet(): String { return \"hi\" }");
        assert_eq!(
            details(&symbols),
            [Some("(Int, Int): Int".to_owned()), Some("(): String".to_owned())]
        );
    }

    #[test]
    fn block_body_without_return_type_is_unit() {
        let symbols = outline("fun log(message: String) {\n    println(message)\n}");
        assert_eq!(details(&symbols), [Some("(String): Unit".to_owned())]);
    }

    #[test]
    fn expression_body_without_return_type_has_no_return_part() {
        let symbols = outline("fun double(value: Int) = value * 2");
        assert_eq!(details(&symbols), [Some("(Int)".to_owned())]);
    }

    #[test]
    fn defaults_and_parameter_names_are_left_out() {
        let symbols = outline("fun scale(value: Int, factor: Int = 2): Int { return value * factor }");
        assert_eq!(details(&symbols), [Some("(Int, Int): Int".to_owned())]);
    }

    #[test]
    fn vararg_is_kept_in_the_parameter_list() {
        let symbols = outline("fun sum(vararg values: Int): Int { return 0 }");
        assert_eq!(details(&symbols), [Some("(vararg Int): Int".to_owned())]);
    }

    #[test]
    fn receiver_is_written_before_the_parameter_list() {
        let symbols = outline("fun <T> List<T>.second(): T { return this[1] }");
        assert_eq!(details(&symbols), [Some("List<T>.(): T".to_owned())]);
        let symbols = outline("fun String.shout(): String { return uppercase() }");
        assert_eq!(details(&symbols), [Some("String.(): String".to_owned())]);
    }

    #[test]
    fn function_type_parameters_keep_their_type_and_drop_names() {
        let symbols = outline("fun build(block: StringBuilder.() -> Unit): String { return \"\" }");
        assert_eq!(details(&symbols), [Some("(StringBuilder.() -> Unit): String".to_owned())]);
        let symbols = outline("fun apply(action: (index: Int, Byte) -> Unit) {}");
        assert_eq!(details(&symbols), [Some("((Int, Byte) -> Unit): Unit".to_owned())]);
    }

    #[test]
    fn primary_constructor_detail_lists_all_parameter_types() {
        let symbols = outline("class Person(val name: String, var age: Int, city: String)");
        let constructor = &symbols[0].children[2];
        assert_eq!(constructor.detail.as_deref(), Some("(String, Int, String)"));
        let symbols = outline("class Box(val a: Double)");
        assert_eq!(symbols[0].children[1].detail.as_deref(), Some("(Double)"));
    }

    #[test]
    fn property_detail_is_its_written_type() {
        let symbols = outline("class Box(private val radius: Double) {\n    val size: Int by lazy { 1 }\n    lateinit var name: String\n}");
        assert_eq!(symbols[0].children[0].detail.as_deref(), Some(": Double"));
        assert_eq!(symbols[0].children[1].kind, Kind::Constructor);
        assert_eq!(
            details(&symbols[0].children[2..]),
            [Some(": Int".to_owned()), Some(": String".to_owned())]
        );
    }

    #[test]
    fn property_without_written_type_has_no_detail() {
        let symbols = outline("class Box {\n    val size = 1\n    const val PI = 3.14\n}");
        assert_eq!(details(&symbols[0].children), [None, None]);
    }

    #[test]
    fn extension_property_detail_writes_the_receiver() {
        let symbols = outline("val String.lastChar: Char\n    get() = this[0]");
        assert_eq!(details(&symbols), [Some("String.: Char".to_owned())]);
        let symbols = outline("val <T> List<T>.second: T\n    get() = this[1]");
        assert_eq!(details(&symbols), [Some("List<T>.: T".to_owned())]);
    }

    #[test]
    fn accessors_have_no_detail() {
        let symbols = outline("class Box {\n    var size: Int = 1\n        get() = field\n}");
        assert_eq!(details(&symbols[0].children[0].children), [None]);
    }

    #[test]
    fn secondary_constructor_detail_lists_its_parameter_types() {
        let symbols = outline("class Parsed(val a: Int) { constructor(s: String) : this(s.toInt()) }");
        assert_eq!(symbols[0].children[1].detail.as_deref(), Some("(Int)"));
        assert_eq!(symbols[0].children[2].detail.as_deref(), Some("(String)"));
    }

    #[test]
    fn companion_in_one_line_interface_is_read_as_recorded() {
        let symbols = outline("interface Maker { companion object { fun build() {} } }");
        assert_eq!(names(&symbols), [("Maker".to_owned(), Kind::Interface)]);
        assert_eq!(names(&symbols[0].children), [("Companion".to_owned(), Kind::Object)]);
        assert_eq!(
            names(&symbols[0].children[0].children),
            [("build".to_owned(), Kind::Method)]
        );
        assert_eq!(symbols[0].children[0].children[0].detail.as_deref(), Some("(): Unit"));
    }

    #[test]
    fn unnamed_and_named_companions_in_one_line_classes_are_read_as_recorded() {
        let symbols = outline("class Factory { companion object { fun make(): Factory = Factory() } }");
        assert_eq!(names(&symbols), [("Factory".to_owned(), Kind::Class)]);
        assert_eq!(names(&symbols[0].children), [("Companion".to_owned(), Kind::Object)]);
        assert_eq!(
            names(&symbols[0].children[0].children),
            [("make".to_owned(), Kind::Method)]
        );
        let symbols = outline("class Registry { companion object Lookup { fun find() {} } }");
        assert_eq!(names(&symbols[0].children), [("Lookup".to_owned(), Kind::Object)]);
        assert_eq!(
            names(&symbols[0].children[0].children),
            [("find".to_owned(), Kind::Method)]
        );
    }

    #[test]
    fn enum_entries_with_bodies_in_one_line_are_read_as_recorded() {
        let symbols = outline(
            "enum class Op { ADD { override fun apply(): Int = 1 }, SUB { override fun apply(): Int = 2 }; abstract fun apply(): Int }",
        );
        assert_eq!(names(&symbols), [("Op".to_owned(), Kind::Enum)]);
        assert_eq!(
            names(&symbols[0].children),
            [
                ("ADD".to_owned(), Kind::EnumMember),
                ("SUB".to_owned(), Kind::EnumMember),
                ("apply".to_owned(), Kind::Method),
            ]
        );
        assert_eq!(names(&symbols[0].children[0].children), [("apply".to_owned(), Kind::Method)]);
        assert_eq!(names(&symbols[0].children[1].children), [("apply".to_owned(), Kind::Method)]);
    }

    #[test]
    fn a_property_on_a_one_line_body_ends_before_the_space_and_brace() {
        let symbols = outline("class A { val x = 1 }");
        let property = &symbols[0].children[0];
        assert_eq!(property.name, "x");
        assert_eq!(property.end, at(2, 19));
    }

    #[test]
    fn the_last_entry_of_a_one_line_enum_keeps_its_range_beside_a_one_line_companion() {
        let symbols = outline("enum class E { A, B }\nclass C { companion object { fun f() {} } }");
        assert_eq!(names(&symbols), [("E".to_owned(), Kind::Enum), ("C".to_owned(), Kind::Class)]);
        assert_eq!(symbols[0].children[1].end, at(2, 19));
        assert_eq!(names(&symbols[1].children), [("Companion".to_owned(), Kind::Object)]);
    }

    #[test]
    fn a_data_class_is_a_struct_and_a_data_object_is_not() {
        let symbols = outline("data class D(val x: Int)\ndata object O\nclass C");
        assert_eq!(
            names(&symbols),
            [
                ("D".to_owned(), Kind::Struct),
                ("O".to_owned(), Kind::Object),
                ("C".to_owned(), Kind::Class),
            ]
        );
    }

    /// The object literal of a function's first property (`val a = TEXT`).
    fn object_in_function(text: &str) -> Symbol {
        let symbols = outline(&format!("fun run() {{\n    val a = {text}\n}}"));
        symbols[0].children[0].clone()
    }

    #[test]
    fn kdoc_then_annotation_with_arguments_starts_the_range() {
        let symbols = outline("/** Doc. */\n@JvmName(\"x\")\nfun second(): Int = 1");
        assert_eq!(symbols[0].start, at(2, 0));
        assert!(!symbols[0].deprecated);
        assert_eq!(symbols[0].selection, (at(4, 4), at(4, 10)));
    }

    #[test]
    fn deprecated_annotation_with_arguments_before_a_function() {
        let symbols = outline("@Deprecated(\"x\")\nfun third(): Int = 1");
        assert_eq!(symbols[0].start, at(2, 0));
        assert!(symbols[0].deprecated);
    }

    #[test]
    fn kdoc_and_two_annotations_before_a_private_function() {
        let symbols = outline("/** Doc. */\n@Deprecated(\"x\")\n@JvmName(\"y\")\nprivate fun fourth(): Int = 1");
        assert_eq!(symbols[0].start, at(2, 0));
        assert!(symbols[0].deprecated);
    }

    #[test]
    fn annotation_then_kdoc_keeps_the_annotation_as_start() {
        let symbols = outline("@JvmName(\"z\")\n/** Doc. */\nfun fifth(): Int = 1");
        assert_eq!(symbols[0].start, at(2, 0));
        assert!(!symbols[0].deprecated);
    }

    #[test]
    fn comment_after_annotation_does_not_move_the_start() {
        let symbols = outline("/** Doc. */\n@Suppress(\"x\")\n// note\nfun noted(): Int = 1");
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(symbols[0].selection, (at(5, 4), at(5, 9)));
    }

    #[test]
    fn blank_line_and_another_annotation_keep_the_start() {
        let symbols = outline("/** Doc. */\n@Suppress(\"x\")\n\n@Suppress(\"y\")\nfun gap(): Int = 1");
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(names(&symbols), [("gap".to_owned(), Kind::Function)]);
    }

    #[test]
    fn annotated_class_and_object_keep_the_kdoc_start() {
        let symbols = outline("/** Doc. */\n@Suppress(\"x\")\nclass Sixth");
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(symbols[0].kind, Kind::Class);
        let symbols = outline("@Suppress(\"x\")\nobject Obj");
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(symbols[0].kind, Kind::Object);
    }

    #[test]
    fn space_before_the_arguments_still_makes_an_annotation() {
        let symbols = outline("@Suppress (\"x\")\nfun spaced(): Int = 1");
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(names(&symbols), [("spaced".to_owned(), Kind::Function)]);
    }

    #[test]
    fn deprecated_operator_with_kdoc_is_an_operator_from_its_start() {
        let symbols = outline("/** Doc. */\n@Deprecated(\"x\")\noperator fun V.get(i: Int): Int = i");
        assert_eq!(symbols[0].kind, Kind::Operator);
        assert_eq!(symbols[0].start, at(2, 0));
        assert!(symbols[0].deprecated);
    }

    #[test]
    fn annotated_function_body_keeps_kdoc_and_deprecation() {
        let symbols = outline("fun run() {\n    /** Doc. */\n    @Suppress(\"x\")\n    @Deprecated(\"y\")\n    fun d(): Int = 1\n}");
        let local = &symbols[0].children[0];
        assert_eq!(local.name, "d");
        assert_eq!(local.start, at(3, 4));
        assert!(local.deprecated);
    }

    #[test]
    fn annotated_expression_in_a_body_drops_the_comment_start() {
        let symbols = outline("fun run() {\n    /** Doc. */\n    @Suppress(\"x\") (a)\n    fun e(): Int = 1\n}");
        let local = &symbols[0].children[0];
        assert_eq!(local.name, "e");
        assert_eq!(local.start, at(5, 4));
        assert!(!local.deprecated);
    }

    #[test]
    fn operator_kind_for_a_function_that_is_not_a_member() {
        let symbols = outline("operator fun V.plus(o: V): V = o");
        assert_eq!(names(&symbols), [("plus".to_owned(), Kind::Operator)]);
        let symbols = outline("fun run() {\n    operator fun V.minus(o: V): V = o\n}");
        assert_eq!(names(&symbols[0].children), [("minus".to_owned(), Kind::Operator)]);
        let symbols = outline("operator fun V.custom(): V = this");
        assert_eq!(symbols[0].kind, Kind::Operator);
    }

    #[test]
    fn operator_kind_for_modifier_combinations() {
        let symbols = outline("operator infix fun V.add2(o: V): V = o");
        assert_eq!(symbols[0].kind, Kind::Operator);
        let symbols = outline("private operator fun V.neg(): V = this");
        assert_eq!(symbols[0].kind, Kind::Operator);
        let symbols = outline("@Suppress(\"x\") operator fun V.inc2(): V = this");
        assert_eq!(symbols[0].kind, Kind::Operator);
    }

    #[test]
    fn operator_member_stays_a_method() {
        let symbols = outline("class C {\n    operator fun get(i: Int): Int = i\n    operator fun V.set2(i: Int): Int = i\n}");
        assert_eq!(
            names(&symbols[0].children),
            [("get".to_owned(), Kind::Method), ("set2".to_owned(), Kind::Method)]
        );
        let symbols = outline("interface I {\n    operator fun get(i: Int): Int\n}");
        assert_eq!(names(&symbols[0].children), [("get".to_owned(), Kind::Method)]);
        let symbols = outline("class C {\n    companion object {\n        operator fun get(i: Int): Int = i\n    }\n}");
        assert_eq!(names(&symbols[0].children[0].children), [("get".to_owned(), Kind::Method)]);
        let symbols = outline("fun run() {\n    val a = object {\n        operator fun get(i: Int): Int = i\n    }\n}");
        assert_eq!(names(&symbols[0].children[0].children), [("get".to_owned(), Kind::Method)]);
    }

    #[test]
    fn function_without_operator_modifier_is_not_an_operator() {
        let symbols = outline("infix fun V.to2(o: V): V = o");
        assert_eq!(symbols[0].kind, Kind::Function);
        let symbols = outline("fun V.get(i: Int): Int = i\nfun plus(): Int = 1");
        assert_eq!(names(&symbols), [("get".to_owned(), Kind::Function), ("plus".to_owned(), Kind::Function)]);
    }

    #[test]
    fn anonymous_object_without_supertype_is_named_object() {
        let symbols = object_in_function("object { val z = 1 }");
        assert_eq!(symbols.name, "object");
        assert_eq!(symbols.kind, Kind::Object);
        assert_eq!(symbols.selection, (at(3, 12), at(3, 18)));
    }

    #[test]
    fn object_name_is_its_supertype_list_as_written() {
        let cases = [
            ("object : A { val z = 1 }", "object : A"),
            ("object:A{ val z = 1 }", "object : A"),
            ("object   :   A   { }", "object : A"),
            ("object : A, B<Int> { }", "object : A, B<Int>"),
            ("object : Base<Int>(1, \"x\") { }", "object : Base<Int>(1, \"x\")"),
            ("object : A by a {}", "object : A by a"),
            ("object : A /* note */ { }", "object : A"),
            ("object /* note */ : A { }", "object : A"),
        ];
        for (text, expected) in cases {
            assert_eq!(object_in_function(text).name, expected, "{text}");
        }
    }

    #[test]
    fn object_name_keeps_line_breaks_and_inner_comments() {
        let symbols = object_in_function("object : Base<Int>(\n      1,\n      \"x\"\n    ) { }");
        assert_eq!(symbols.name, "object : Base<Int>(\n      1,\n      \"x\"\n    )");
        let symbols = object_in_function("object :\n    A,\n    B<Int> {\n}");
        assert_eq!(symbols.name, "object : A,\n    B<Int>");
        let symbols = object_in_function("object : A, // first\n    B<Int> { }");
        assert_eq!(symbols.name, "object : A, // first\n    B<Int>");
    }

    #[test]
    fn object_name_turns_crlf_into_lf() {
        let symbols = object_in_function("object : A,\r\n    B<Int> { }");
        assert_eq!(symbols.name, "object : A,\n    B<Int>");
    }

    #[test]
    fn nothing_in_a_supertype_list_is_listed() {
        let symbols = object_in_function("object : Base3({ object : A3 {} }) { val z = 1 }");
        assert_eq!(names(&symbols.children), [("z".to_owned(), Kind::Property)]);
        let symbols = object_in_function("object : Base3(run { fun g(): Int = 1; g() }) {}");
        assert!(symbols.children.is_empty());
        let symbols = object_in_function("object : A3 by object : A3 {} {}");
        assert_eq!(symbols.name, "object : A3 by object : A3 {}");
        assert!(symbols.children.is_empty());
        let symbols = outline("class X : Base3(object : A3 {})");
        assert!(symbols[0].children.is_empty());
    }

    #[test]
    fn operator_on_its_own_line_makes_the_next_function_an_operator() {
        let symbols = outline("operator\nfun V.rem(): Int = 1");
        assert_eq!(names(&symbols), [("rem".to_owned(), Kind::Operator)]);
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(symbols[0].selection, (at(3, 6), at(3, 9)));
    }

    #[test]
    fn const_on_its_own_line_makes_the_next_property_a_constant() {
        let symbols = outline("const\nval X = 1");
        assert_eq!(names(&symbols), [("X".to_owned(), Kind::Constant)]);
        assert_eq!(symbols[0].start, at(2, 0));
    }

    #[test]
    fn enum_on_its_own_line_makes_the_next_class_an_enum() {
        let symbols = outline("enum\nclass E { A }");
        assert_eq!(names(&symbols), [("E".to_owned(), Kind::Enum)]);
        assert_eq!(symbols[0].start, at(2, 0));
    }

    #[test]
    fn modifiers_on_their_own_lines_in_a_body_start_their_declarations() {
        let symbols = outline("fun run() {\n    val u = 1\n    data\n    class D(val x: Int)\n    operator\n    fun V.neg(): Int = 1\n}");
        let run = &symbols[0];
        assert_eq!(
            names(&run.children),
            [("D".to_owned(), Kind::Struct), ("neg".to_owned(), Kind::Operator)]
        );
        assert_eq!(run.children[0].start, at(4, 4));
        assert_eq!(run.children[1].start, at(6, 4));
    }

    #[test]
    fn a_lone_modifier_word_with_no_declaration_after_it_changes_nothing() {
        let symbols = outline("val x = 1\noperator\n");
        assert_eq!(names(&symbols), [("x".to_owned(), Kind::Property)]);
    }

    #[test]
    fn annotated_parenthesized_expression_before_a_local_function_changes_nothing() {
        let symbols = outline("fun f() {\n    @Suppress(\"x\") (a)\n    fun g() = 1\n}");
        let f = &symbols[0];
        assert_eq!(names(&f.children), [("g".to_owned(), Kind::Function)]);
        assert_eq!(f.children[0].start, at(4, 4));
    }

    #[test]
    fn annotated_infix_expression_before_a_local_function_changes_nothing() {
        let symbols = outline("fun f() {\n    @Suppress(\"x\") a to b\n    fun g() = 1\n}");
        let f = &symbols[0];
        assert_eq!(names(&f.children), [("g".to_owned(), Kind::Function)]);
        assert_eq!(f.children[0].start, at(4, 4));
    }

    #[test]
    fn annotated_enum_class_is_an_enum_with_its_entries() {
        let symbols = outline("@Foo enum class E { A }");
        assert_eq!(names(&symbols), [("E".to_owned(), Kind::Enum)]);
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(names(&symbols[0].children), [("A".to_owned(), Kind::EnumMember)]);
    }

    #[test]
    fn annotated_annotation_class_is_a_class_from_its_annotation() {
        let symbols = outline("@Foo annotation class M");
        assert_eq!(names(&symbols), [("M".to_owned(), Kind::Class)]);
        assert_eq!(symbols[0].start, at(2, 0));
    }

    #[test]
    fn annotated_data_object_is_an_object_with_its_property() {
        let symbols = outline("@Foo data object O { val x = 1 }");
        assert_eq!(names(&symbols), [("O".to_owned(), Kind::Object)]);
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(names(&symbols[0].children), [("x".to_owned(), Kind::Property)]);
    }

    #[test]
    fn annotations_on_their_own_lines_before_a_private_function() {
        let symbols = outline("@Foo(\"x\")\n@Bar\nprivate fun f() = 1");
        assert_eq!(names(&symbols), [("f".to_owned(), Kind::Function)]);
        assert_eq!(symbols[0].start, at(2, 0));
    }

    #[test]
    fn deprecated_annotation_before_a_private_class_sets_the_flag() {
        let symbols = outline("@Deprecated(\"x\")\n@Bar\nprivate class C");
        assert_eq!(names(&symbols), [("C".to_owned(), Kind::Class)]);
        assert_eq!(symbols[0].start, at(2, 0));
        assert!(symbols[0].deprecated);
    }

    #[test]
    fn annotation_argument_with_a_non_ascii_character_keeps_the_positions() {
        let symbols = outline("@Foo(\"\u{e9}\") private class C");
        assert_eq!(names(&symbols), [("C".to_owned(), Kind::Class)]);
        assert_eq!(symbols[0].start, at(2, 0));
        assert_eq!(symbols[0].selection, (at(2, 24), at(2, 25)));
    }

    #[test]
    fn object_without_a_body_is_an_object_named_by_its_supertype_and_the_next_declaration_stays() {
        let symbols = outline("val a = object : A\nfun after(): Int = 2");
        assert_eq!(
            names(&symbols),
            [("a".to_owned(), Kind::Property), ("after".to_owned(), Kind::Function)]
        );
        assert_eq!(
            names(&symbols[0].children),
            [("object : A".to_owned(), Kind::Object)]
        );
        assert_eq!(symbols[0].children[0].start, at(2, 8));
    }

    #[test]
    fn objects_without_a_body_in_a_function_body_are_children_of_the_function() {
        let symbols = outline(
            "fun run() {\n    val a = object : Base(1)\n    fun h(): Int = 1\n    use(object : A)\n}",
        );
        let run = &symbols[0];
        assert_eq!(
            names(&run.children),
            [
                ("object : Base(1)".to_owned(), Kind::Object),
                ("h".to_owned(), Kind::Function),
                ("object : A".to_owned(), Kind::Object),
            ]
        );
    }

    #[test]
    fn object_without_a_body_keeps_the_line_break_of_its_supertype_list() {
        let symbols = outline("val a = object : A,\n    B by b");
        assert_eq!(names(&symbols[0].children), [("object : A,\n    B by b".to_owned(), Kind::Object)]);
    }

    #[test]
    fn object_without_a_body_ends_where_the_next_declaration_starts() {
        let symbols = outline("val a = object : A\n\nfun after(): Int = 2");
        assert_eq!(symbols[0].end, at(4, 0));
        assert_eq!(symbols[0].children[0].end, at(4, 0));
        assert_eq!(symbols[1].start, at(4, 0));
    }
}
