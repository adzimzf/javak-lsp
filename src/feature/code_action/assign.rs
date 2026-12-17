use super::finals::is_statement_or_member;
use super::inline::{fresh, names_around};
use super::*;

// ------------------------------------------------------ assign statement

/// `Assign statement to new local variable` and `… new field` in an
/// expression statement whose value is not void and not an assignment.
pub(super) fn assign_to_variable(
    snapshot: &Snapshot,
    file: &FileView,
    path: &[&Syn],
) -> Vec<Action> {
    // `new a.B` without its parentheses, which JDT reads as a creation.
    let unfinished = path.iter().rev().find(|node| {
        node.kind == "ERROR"
            && node
                .children
                .first()
                .is_some_and(|first| first.kind == "new")
            && node
                .children
                .get(1)
                .is_some_and(|created| created.kind.ends_with("type_identifier"))
            && node.children.len() == 2
    });
    let Some(statement) = unfinished.or_else(|| {
        path.iter()
            .rev()
            .find(|node| is_statement_or_member(&node.kind))
    }) else {
        return Vec::new();
    };
    if statement.kind != "expression_statement" && unfinished.is_none() {
        return Vec::new();
    }
    let expression = if unfinished.is_some() {
        Some(*statement)
    } else {
        statement
            .children
            .iter()
            .find(|child| !matches!(child.kind.as_str(), ";") && !child.kind.ends_with("comment"))
    };
    let Some(expression) = expression else {
        return Vec::new();
    };
    // The type of the value as written, and a name for it.
    let (written, suggested) = match expression.kind.as_str() {
        "ERROR" => {
            let created = &expression.children[1];
            let simple = created
                .text
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_owned();
            (created.text.clone(), decapitalized(&simple))
        }
        "object_creation_expression" => {
            let Some(created) = expression.child("type") else {
                return Vec::new();
            };
            let simple = created
                .text
                .split('<')
                .next()
                .unwrap_or_default()
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_owned();
            (created.text.clone(), decapitalized(&simple))
        }
        "update_expression" => ("int".to_owned(), "i".to_owned()),
        "method_invocation" => {
            let Some(method) = snapshot.invoked(expression, file) else {
                return Vec::new();
            };
            let Some(returned) = method
                .node
                .child("type")
                .filter(|written| written.text != "void")
            else {
                return Vec::new();
            };
            let name = method.name.text.as_str();
            let base = ["get", "is", "to"]
                .iter()
                .find_map(|prefix| {
                    name.strip_prefix(prefix)
                        .filter(|rest| rest.starts_with(char::is_uppercase))
                })
                .map_or_else(|| name.to_owned(), decapitalized);
            (returned.text.clone(), base)
        }
        _ => return Vec::new(),
    };
    let mut taken = names_around(file, expression);
    let local = fresh(&suggested, &mut taken);
    // jdtls rewrites the statement whole, the comment after it on its line
    // with it, and sends the edits of the action as one.
    let tail = trailing_comment_end(file, statement.end);
    // A statement the parser repaired has nothing after it to take along.
    let (tail, original) = if unfinished.is_some() {
        (expression.start, String::new())
    } else {
        (tail, file.text_between(expression.start, tail))
    };
    let assign_local = vec![Edit {
        start: expression.start,
        end: tail,
        text: format!("{written} {local} = {original}"),
    }];
    let mut assign_field = vec![Edit {
        start: expression.start,
        end: tail,
        text: format!("{local} = {original}"),
    }];
    if let Some(body) = path.iter().rev().find(|node| {
        matches!(
            node.kind.as_str(),
            "class_body" | "enum_body" | "interface_body"
        )
    }) {
        // Where the member the statement is in is static, so is the field.
        let statically = path
            .iter()
            .rev()
            .find(|node| {
                matches!(
                    node.kind.as_str(),
                    "method_declaration" | "static_initializer" | "constructor_declaration"
                )
            })
            .is_some_and(|callable| {
                callable.kind == "static_initializer"
                    || callable.first("modifiers").is_some_and(|modifiers| {
                        modifiers.text.split_whitespace().any(|word| word == "static")
                    })
            });
        let declaration = format!(
            "private {}{written} {local};",
            if statically { "static " } else { "" }
        );
        // After the last field, written with a tab as jdtls writes what it
        // generates; where there is none, as the first member is indented.
        match body
            .children
            .iter()
            .rfind(|member| member.kind == "field_declaration")
        {
            Some(last) => assign_field.push(Edit {
                start: last.end,
                end: last.end,
                text: format!("\n\t{declaration}"),
            }),
            None => {
                let open = Position {
                    line: body.start.line,
                    column: body.start.column + 1,
                };
                let member = body
                    .children
                    .iter()
                    .find(|child| !matches!(child.kind.as_str(), "{" | "}"));
                let indent = member.map_or_else(
                    || "    ".to_owned(),
                    |member| indentation(file, member.start.line),
                );
                assign_field.push(Edit {
                    start: open,
                    end: open,
                    text: format!("\n{indent}{declaration}"),
                });
            }
        }
    }
    vec![
        document(
            file,
            "Assign statement to new local variable",
            ASSIGN_VARIABLE,
            assign_local,
            Form::Document,
        ),
        document(
            file,
            "Assign statement to new field",
            ASSIGN_FIELD,
            covering(file, assign_field),
            Form::Document,
        ),
    ]
}

pub(super) fn decapitalized(name: &str) -> String {
    let mut characters = name.chars();
    characters
        .next()
        .map(|first| first.to_lowercase().collect::<String>() + characters.as_str())
        .unwrap_or_default()
}

/// Where the comment that follows `end` on its line ends, else `end`.
fn trailing_comment_end(file: &FileView, end: Position) -> Position {
    let line = line_text(file, end.line);
    let mut units = 0;
    let rest: String = line
        .chars()
        .skip_while(|character| {
            let skipped = units < end.column;
            units += character.len_utf16() as u32;
            skipped
        })
        .collect();
    let trimmed = rest.trim_start();
    let gap = (rest.len() - trimmed.len()) as u32;
    let comment = if trimmed.starts_with("//") {
        trimmed.trim_end()
    } else if trimmed.starts_with("/*") {
        match trimmed.find("*/") {
            Some(close) => &trimmed[..close + 2],
            None => return end,
        }
    } else {
        return end;
    };
    Position {
        line: end.line,
        column: end.column + gap + comment.encode_utf16().count() as u32,
    }
}
