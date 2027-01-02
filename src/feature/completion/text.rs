use crate::language::Language;
use super::*;

/// The identifier characters written just before the cursor.
pub fn typed_prefix(text: &str, at: Position) -> String {
    let Some(line) = text.lines().nth(at.line as usize) else {
        return String::new();
    };
    let characters: Vec<char> = line.chars().collect();
    let column = (at.column as usize).min(characters.len());
    let start = characters[..column]
        .iter()
        .rposition(|character| !is_name_character(*character))
        .map_or(0, |boundary| boundary + 1);
    characters[start..column].iter().collect()
}

/// `text` with the space after each comma inside `<…>` dropped. jdtls
/// prints a type from its signature, so its type arguments are written
/// with no space after the comma (`Map<String,Integer>`).
pub fn tight_type_arguments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        match character {
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ',' if depth > 0 => {
                out.push(',');
                while characters.peek() == Some(&' ') {
                    characters.next();
                }
                continue;
            }
            _ => {}
        }
        out.push(character);
    }
    out
}

pub(super) fn is_name_character(character: char) -> bool {
    character.is_alphanumeric() || character == '_' || character == '$'
}

/// The file with the name being typed completed by the placeholder.
pub(super) fn probe(text: &str, at: Position, prefix: &str) -> String {
    let mut lines: Vec<String> = text.lines().map(str::to_owned).collect();
    while lines.len() <= at.line as usize {
        lines.push(String::new());
    }
    let line = &mut lines[at.line as usize];
    let characters: Vec<char> = line.chars().collect();
    let column = (at.column as usize).min(characters.len());
    let start = column - prefix.chars().count();
    let before: String = characters[..start].iter().collect();
    // The cursor may sit inside a word: the rest of a name is the name
    // being replaced (`A|rrays.equals(…)`), a keyword stays where it is
    // (`|package com.demo;`).
    let rest = characters[column..]
        .iter()
        .take_while(|character| is_name_character(**character))
        .count();
    let word: String = characters[column..column + rest].iter().collect();
    let (skipped, separator) = if rest == 0 {
        (0, "")
    } else if JAVA_KEYWORDS.contains(&word.as_str()) {
        (0, " ")
    } else {
        (rest, "")
    };
    let after: String = characters[column + skipped..].iter().collect();
    *line = format!("{before}{PROBE}{separator}{after}");
    lines.join("\n") + "\n"
}

/// The words a name cannot be, so a cursor right before one is not in a
/// name.
pub(super) const JAVA_KEYWORDS: &[&str] = &[
    "abstract",
    "assert",
    "boolean",
    "break",
    "byte",
    "case",
    "catch",
    "char",
    "class",
    "const",
    "continue",
    "default",
    "do",
    "double",
    "else",
    "enum",
    "extends",
    "final",
    "finally",
    "float",
    "for",
    "goto",
    "if",
    "implements",
    "import",
    "instanceof",
    "int",
    "interface",
    "long",
    "native",
    "new",
    "package",
    "private",
    "protected",
    "public",
    "return",
    "short",
    "static",
    "strictfp",
    "super",
    "switch",
    "synchronized",
    "this",
    "throw",
    "throws",
    "transient",
    "try",
    "void",
    "volatile",
    "while",
    "true",
    "false",
    "null",
    "var",
    "record",
    "sealed",
    "non",
    "permits",
    "yield",
    "fun",
    "val",
    "object",
    "companion",
    "data",
    "when",
    "is",
    "in",
    "as",
    "typealias",
    "override",
    "open",
    "internal",
    "lateinit",
    "suspend",
    "inline",
];

/// Where the placeholder ended up.
pub(super) fn probe_node(tree: &Syn) -> Option<&Syn> {
    tree.walk()
        .into_iter()
        .find(|node| is_identifier(node) && node.text == PROBE)
}

/// Whether the cursor is in a comment or in a string: nothing is offered
/// in text.
pub(super) fn in_comment_or_string(language: Language, text: &str, at: Position) -> bool {
    if let Some(answer) = features(language).in_comment_or_string(text, at) {
        return answer;
    }
    let Some(line) = text.lines().nth(at.line as usize) else {
        return false;
    };
    let before: String = line.chars().take(at.column as usize).collect();
    if let Some(comment) = before.find("//") {
        let _ = comment;
        return true;
    }
    // A text block's `"""` opens and closes, whatever lines lie between.
    let offset: usize = text
        .lines()
        .take(at.line as usize)
        .map(|earlier| earlier.len() + 1)
        .sum::<usize>()
        + before.len();
    let written = text.get(..offset.min(text.len())).unwrap_or(text);
    if written.matches("\"\"\"").count() % 2 == 1 {
        return true;
    }
    let quotes = before.matches('"').count() - 3 * before.matches("\"\"\"").count();
    quotes % 2 == 1 || in_block_comment(text, at)
}

/// The dotted name written so far after `import module`, where the
/// cursor is in one.
pub(super) fn module_import_written(text: &str, at: Position) -> Option<String> {
    let line = text.lines().nth(at.line as usize)?;
    let before: String = line.chars().take(at.column as usize).collect();
    let rest = before.trim_start().strip_prefix("import")?;
    let rest = rest
        .strip_prefix(char::is_whitespace)?
        .trim_start()
        .strip_prefix("module")?;
    let dotted = rest.strip_prefix(char::is_whitespace)?.trim_start();
    dotted
        .chars()
        .all(|character| character.is_alphanumeric() || character == '_' || character == '.')
        .then(|| dotted.to_owned())
}

/// Right after the `/**` of an empty Javadoc comment above a declaration,
/// what jdtls offers there: the comment written out, a tag for each of
/// the declaration's type parameters, parameters, result and exceptions.
pub(super) fn javadoc_stub(file: &FileView, at: Position) -> Option<Proposal> {
    let line = file.text.lines().nth(at.line as usize)?;
    let before: String = line.chars().take(at.column as usize).collect();
    let after: String = line.chars().skip(at.column as usize).collect();
    if !before.trim_end().ends_with("/**") || !matches!(after.trim(), "" | "*/") {
        return None;
    }
    // Only an empty comment is written out.
    let comment = file
        .tree
        .walk()
        .into_iter()
        .find(|node| node.kind == "block_comment" && node.start < at && at <= node.end)?;
    let inside = comment
        .text
        .trim_start_matches("/**")
        .trim_end_matches("*/");
    if !inside
        .chars()
        .all(|character| character.is_whitespace() || character == '*')
    {
        return None;
    }
    let declaration = file
        .tree
        .walk()
        .into_iter()
        .filter(|node| node.start > at)
        .filter(|node| {
            is_type_declaration(node)
                || matches!(
                    node.kind.as_str(),
                    "method_declaration" | "constructor_declaration" | "field_declaration"
                )
        })
        .min_by_key(|node| node.start)?;
    let mut tags = Vec::new();
    if let Some(parameters) = declaration.child("type_parameters") {
        for parameter in parameters.all("type_parameter") {
            if let Some(name) = parameter
                .children
                .iter()
                .find(|child| child.kind == "type_identifier" || child.kind == "identifier")
            {
                tags.push(format!("@param <{}>", name.text));
            }
        }
    }
    if matches!(
        declaration.kind.as_str(),
        "method_declaration" | "constructor_declaration"
    ) {
        for parameter in crate::feature::semantic::parameters(declaration, &Bindings::new()) {
            tags.push(format!("@param {}", parameter.name));
        }
        if declaration
            .child("type")
            .is_some_and(|returns| returns.kind != "void_type")
        {
            tags.push("@return".to_owned());
        }
        if let Some(throws) = declaration.first("throws") {
            for thrown in throws
                .children
                .iter()
                .filter(|child| child.kind != "throws" && child.kind != ",")
            {
                tags.push(format!("@throws {}", thrown.text));
            }
        }
    }
    // With no tag to write, jdtls offers nothing.
    if tags.is_empty() {
        return None;
    }
    let lines: String = tags.iter().map(|tag| format!(" * {tag}\n")).collect();
    let name = "Javadoc comment".to_owned();
    Some(Proposal {
        name: name.clone(),
        label: name,
        label_detail: None,
        kind: OfferKind::Keyword,
        sort: "0000".to_owned(),
        names: Vec::new(),
        qualified: None,
        shown: Shown {
            kind: Some(ItemKind::Snippet),
            insert: Some(format!("\n * ${{0}}\n{lines}")),
            documentation: Some(lines),
            snippet: true,
            no_import: true,
            ..Shown::default()
        },
    })
}

/// Whether more block comments were opened above the cursor than closed.
pub(super) fn in_block_comment(text: &str, at: Position) -> bool {
    let above: String = text
        .lines()
        .take(at.line as usize + 1)
        .collect::<Vec<_>>()
        .join("\n");
    let opened = above.matches("/*").count();
    let closed = above.matches("*/").count();
    opened > closed
}
