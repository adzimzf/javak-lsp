use super::accessors::written_type;
use super::quick_assists::added_import;
use super::*;

// ---------------------------------------------------------------- inline

/// `Inline Method` on a call of a method with a body whose only `return`
/// is its last statement: the call replaced by the body.
pub(super) fn inline_method(snapshot: &Snapshot, file: &FileView, path: &[&Syn]) -> Option<Action> {
    let name = path.last().filter(|node| node.kind == "identifier")?;
    let call = path.iter().rev().find(|node| {
        node.kind == "method_invocation"
            && node
                .child("name")
                .is_some_and(|named| named.start == name.start)
    })?;
    let method = snapshot.invoked(call, file)?;
    if method.node.kind != "method_declaration" {
        return None;
    }
    let body = method.node.child("body")?;
    let statements: Vec<&Syn> = body
        .children
        .iter()
        .filter(|child| {
            !matches!(
                child.kind.as_str(),
                "{" | "}" | "line_comment" | "block_comment"
            )
        })
        .collect();
    // JDT's conditions on where the call is. A `return` before the last
    // statement interrupts the flow: only a call that is itself returned
    // takes such a body. Inside an expression, a body of more than its
    // `return` fits only an assignment, a variable's only initializer or
    // a lambda's body.
    let interrupted = statements.iter().enumerate().any(|(index, statement)| {
        let last = index + 1 == statements.len();
        statement.walk().into_iter().any(|node| {
            node.kind == "return_statement"
                && !(last && std::ptr::eq(node, *statement))
                && !inside_lambda_or_class(statement, node)
        })
    });
    let parent = path
        .iter()
        .rposition(|node| std::ptr::eq(*node, *call))
        .and_then(|index| index.checked_sub(1))
        .map(|index| path[index]);
    let parent_kind = parent.map_or("", |parent| parent.kind.as_str());
    let simple_function = statements.is_empty()
        || (statements.len() == 1 && statements[0].kind == "return_statement");
    // A call through `super` is checked only as a statement of its own.
    let through_super = call
        .child("object")
        .is_some_and(|object| object.kind == "super");
    match parent_kind {
        "expression_statement" if interrupted => return None,
        _ if through_super => {}
        "return_statement" | "yield_statement" => {}
        "expression_statement" if !interrupted => {}
        "expression_statement" => return None,
        _ if interrupted => return None,
        "assignment_expression" | "lambda_expression" => {}
        "variable_declarator" => {
            let single = path
                .iter()
                .rev()
                .find(|node| {
                    matches!(
                        node.kind.as_str(),
                        "local_variable_declaration" | "field_declaration"
                    )
                })
                .is_some_and(|declaration| {
                    declaration.kind == "local_variable_declaration"
                        && declaration.all("variable_declarator").count() == 1
                });
            if !single && !simple_function {
                return None;
            }
        }
        _ if !simple_function => return None,
        _ => {}
    }
    // `Outer.this` cannot be carried to another place.
    let qualified_this = body.walk().into_iter().any(|node| {
        node.kind == "field_access" && node.children.last().is_some_and(|last| last.kind == "this")
    });
    if qualified_this {
        return None;
    }
    let mut tail_returns = Vec::new();
    // A returned call takes the body as it is, its returns kept.
    let into_return = parent_kind == "return_statement" && interrupted;
    if !into_return && !returns_in_tail(&statements, &mut tail_returns) {
        return None;
    }
    // Recursion cannot be inlined.
    let recursive = body.walk().into_iter().any(|node| {
        node.kind == "method_invocation"
            && node
                .child("name")
                .is_some_and(|named| named.text == method.name.text)
            && snapshot
                .invoked(node, method.file)
                .is_some_and(|called| called.node.start == method.node.start)
    });
    if recursive {
        return None;
    }
    // Where the body uses a member the call's place cannot see, the
    // refactoring fails, and jdtls then offers nothing.
    let uses_super = body.walk().into_iter().any(|node| node.kind == "super");
    let through_this = call
        .child("object")
        .is_some_and(|object| object.kind == "this");
    let super_elsewhere = uses_super
        && !through_super
        && (through_this
            || method.file.uri != file.uri
            || snapshot.enclosing(file, call.start).is_none_or(|around| {
                Some(around.node.start)
                    != crate::feature::type_hierarchy::owner(&method).map(|owner| owner.node.start)
            }));
    // JDT checks what the body may see only for a method of the
    // workspace; one read from a library is taken as it is.
    let hidden = !method.file.library && uses_hidden_members(snapshot, file, call, &method, body);
    if super_elsewhere || hidden {
        return None;
    }
    let mut edits = inlined(
        snapshot,
        file,
        call,
        &method,
        &statements,
        &tail_returns,
        into_return,
    )?;
    for import in imports_for_inlined(snapshot, file, &method, body) {
        edits.push(added_import(file, &format!("import {import};")));
    }
    Some(document(file, "Inline Method", INLINE, edits, Form::Document))
}

/// The types `body` names that the caller's file does not see by their
/// simple name, as the imports it then needs.
fn imports_for_inlined(
    snapshot: &Snapshot,
    file: &FileView,
    method: &Found<'_>,
    body: &Syn,
) -> Vec<String> {
    if method.file.uri == file.uri {
        return Vec::new();
    }
    let own_package = snapshot.package(file).unwrap_or_default();
    let existing = imports(file);
    let mut needed: Vec<String> = Vec::new();
    for node in body.walk() {
        if !matches!(node.kind.as_str(), "type_identifier" | "identifier")
            || !node
                .text
                .starts_with(|character: char| character.is_uppercase())
        {
            continue;
        }
        // A type as written is looked up as one: `new X()` names X's
        // constructor otherwise.
        let found = if node.kind == "type_identifier" {
            snapshot.type_named(&node.text, method.file)
        } else {
            snapshot.declaration_at(&method.file.uri, node.start)
        };
        let Some(found) = found else {
            continue;
        };
        if !is_type_declaration(found.node) || found.file.uri == file.uri {
            continue;
        }
        let qualified = snapshot.qualified_type_name(found.file, found.node);
        let package = snapshot.package(found.file).unwrap_or_default();
        let top_level = qualified == format!("{package}.{}", node.text) || qualified == node.text;
        let seen = (top_level && (package == own_package || package == "java.lang"))
            || existing.iter().any(|import| {
                if import.wildcard {
                    top_level && import.name == package
                } else {
                    import.name == qualified || import.last_segment() == node.text
                }
            });
        if !seen && !needed.contains(&qualified) {
            needed.push(qualified);
        }
    }
    needed
}

/// Whether `body` names a member the call's place cannot see: a private
/// one from outside its top-level type, a package-private one from
/// another package.
fn uses_hidden_members(
    snapshot: &Snapshot,
    file: &FileView,
    call: &Syn,
    method: &Found<'_>,
    body: &Syn,
) -> bool {
    let top_level = |file: &FileView, at: Position| {
        path_to(&file.tree, at)
            .into_iter()
            .find(|node| is_type_declaration(node))
            .map(|node| node.start)
    };
    let caller_top = (&file.uri, top_level(file, call.start));
    let caller_package = snapshot.package(file).unwrap_or_default();
    body.walk().into_iter().any(|node| {
        let found = match node.kind.as_str() {
            "type_identifier" => snapshot.type_named(&node.text, method.file),
            "identifier" => snapshot.declaration_at(&method.file.uri, node.start),
            _ => None,
        };
        let Some(found) = found else {
            return false;
        };
        let member = matches!(
            found.node.kind.as_str(),
            "field_declaration" | "method_declaration" | "constructor_declaration"
        ) || is_type_declaration(found.node);
        if !member {
            return false;
        }
        let modifiers = found
            .node
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        let says = |word: &str| modifiers.split_whitespace().any(|written| written == word);
        if says("private") {
            return (&found.file.uri, top_level(found.file, found.node.start)) != caller_top;
        }
        if says("public") {
            return false;
        }
        // A protected one only to its package without a subtype check;
        // the call's place is taken as not one.
        if says("protected") {
            return snapshot.package(found.file).unwrap_or_default() != caller_package;
        }
        // An interface's members are public without saying so.
        let in_interface = path_to(&found.file.tree, found.node.start)
            .into_iter()
            .rev()
            .filter(|around| !std::ptr::eq(*around, found.node))
            .find(|around| is_type_declaration(around))
            .is_some_and(|owner| {
                matches!(
                    owner.kind.as_str(),
                    "interface_declaration" | "annotation_type_declaration"
                )
            });
        !in_interface && snapshot.package(found.file).unwrap_or_default() != caller_package
    })
}

/// The names used in the callable around `call`, which inlined locals
/// must not take.
pub(super) fn names_around(file: &FileView, call: &Syn) -> std::collections::HashSet<String> {
    let path = path_to(&file.tree, call.start);
    // The member of a class body the call is in.
    let callable = path
        .windows(2)
        .rev()
        .find(|pair| {
            matches!(
                pair[0].kind.as_str(),
                "class_body" | "enum_body_declarations" | "interface_body"
            )
        })
        .map(|pair| pair[1]);
    callable
        .map(|callable| {
            callable
                .walk()
                .into_iter()
                .filter(|node| node.kind == "identifier")
                .map(|node| node.text.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// `name`, or `name` with the lowest number after it that is not taken;
/// taken from then on.
pub(super) fn fresh(name: &str, taken: &mut std::collections::HashSet<String>) -> String {
    let mut chosen = name.to_owned();
    let mut number = 1;
    while taken.contains(&chosen) {
        number += 1;
        chosen = format!("{name}{number}");
    }
    taken.insert(chosen.clone());
    chosen
}

/// The locals a statement declares, catch and loop variables too.
fn declared_locals(statement: &Syn) -> Vec<String> {
    let mut names = Vec::new();
    for node in statement.walk() {
        match node.kind.as_str() {
            "local_variable_declaration" => names.extend(
                node.children
                    .iter()
                    .filter(|child| child.kind == "variable_declarator")
                    .filter_map(|declarator| declarator.child("name"))
                    .map(|name| name.text.clone()),
            ),
            "catch_formal_parameter" | "enhanced_for_statement" | "resource" => {
                names.extend(node.child("name").map(|name| name.text.clone()));
            }
            _ => {}
        }
    }
    names
}

/// Whether every `return` of `statements` ends them or ends a branch that
/// does (an `if`'s, a block's, a `try`'s, a `synchronized`'s), gathering
/// those returns.
fn returns_in_tail<'a>(statements: &[&'a Syn], returns: &mut Vec<&'a Syn>) -> bool {
    for (index, statement) in statements.iter().enumerate() {
        let last = index + 1 == statements.len();
        if !last {
            let returns_early = statement.walk().into_iter().any(|node| {
                node.kind == "return_statement" && !inside_lambda_or_class(statement, node)
            });
            if returns_early {
                return false;
            }
            continue;
        }
        if !tail(statement, returns) {
            return false;
        }
    }
    true
}

/// [`returns_in_tail`] of the statement that ends a body.
pub(super) fn tail<'a>(statement: &'a Syn, returns: &mut Vec<&'a Syn>) -> bool {
    let statements_of = |block: &'a Syn| -> Vec<&'a Syn> {
        block
            .children
            .iter()
            .filter(|child| {
                !matches!(
                    child.kind.as_str(),
                    "{" | "}" | "line_comment" | "block_comment"
                )
            })
            .collect()
    };
    match statement.kind.as_str() {
        "return_statement" => {
            returns.push(statement);
            true
        }
        "block" => returns_in_tail(&statements_of(statement), returns),
        "if_statement" => {
            let branches = [
                statement.child("consequence"),
                statement.child("alternative"),
            ];
            branches
                .into_iter()
                .flatten()
                .all(|branch| tail(branch, returns))
        }
        "try_statement" | "synchronized_statement" => {
            statement
                .children
                .iter()
                .filter(|child| child.kind == "block")
                .take(1)
                .all(|block| tail(block, returns))
                && statement
                    .children
                    .iter()
                    .filter(|child| child.kind == "catch_clause")
                    .all(|clause| clause.child("body").is_none_or(|body| tail(body, returns)))
        }
        _ => !statement.walk().into_iter().any(|node| {
            node.kind == "return_statement" && !inside_lambda_or_class(statement, node)
        }),
    }
}

fn inside_lambda_or_class(statement: &Syn, node: &Syn) -> bool {
    path_to(statement, node.start)
        .iter()
        .any(|between| matches!(between.kind.as_str(), "lambda_expression" | "class_body"))
}

/// The edits that put `method`'s body where `call` is.
pub(super) fn inlined(
    snapshot: &Snapshot,
    file: &FileView,
    call: &Syn,
    method: &Found<'_>,
    statements: &[&Syn],
    tail_returns: &[&Syn],
    into_return: bool,
) -> Option<Vec<Edit>> {
    let arguments: Vec<&Syn> = call
        .child("arguments")
        .map(|arguments| {
            arguments
                .children
                .iter()
                .filter(|child| {
                    !matches!(child.kind.as_str(), "(" | ")" | ",")
                        && !child.kind.ends_with("comment")
                })
                .collect()
        })
        .unwrap_or_default();
    let parameters = parameters_of(method.node);
    let varargs = parameters
        .last()
        .is_some_and(|parameter| parameter.kind == "spread_parameter");
    let fixed = if varargs {
        parameters.len() - 1
    } else {
        parameters.len()
    };
    if if varargs {
        arguments.len() < fixed
    } else {
        arguments.len() != fixed
    } {
        return None;
    }
    // The arguments a varargs parameter takes, passed as its array.
    let mut arguments: Vec<(String, &str)> = arguments
        .iter()
        .take(fixed)
        .map(|argument| (argument.text.clone(), argument.kind.as_str()))
        .collect();
    if varargs {
        let rest: Vec<&str> = call
            .child("arguments")
            .map(|all| {
                all.children
                    .iter()
                    .filter(|child| {
                        !matches!(child.kind.as_str(), "(" | ")" | ",")
                            && !child.kind.ends_with("comment")
                    })
                    .skip(fixed)
                    .map(|child| child.text.as_str())
                    .collect()
            })
            .unwrap_or_default();
        let element = parameters.last().and_then(|parameter| {
            parameter
                .children
                .iter()
                .find(|child| child.kind.ends_with("type") || child.kind == "type_identifier")
        });
        let element = written_type(element);
        arguments.push((
            format!("new {element}[]{{{}}}", rest.join(", ")),
            "array_creation_expression",
        ));
    }
    let receiver = call.child("object").map(|object| object.text.clone());
    let statement = path_to(&file.tree, call.start)
        .into_iter()
        .rev()
        .find(|node| {
            node.kind.ends_with("_statement") || node.kind == "local_variable_declaration"
        })?;
    let indent = indentation(file, statement.start.line);
    // Each parameter becomes its argument, or a local holding it where
    // the argument is not a plain name or literal.
    let mut prelude = Vec::new();
    let mut replacements: Vec<(String, String)> = Vec::new();
    let mut taken = names_around(file, call);
    for (parameter, (argument, kind)) in parameters.iter().zip(&arguments) {
        let name = parameter.child("name").or_else(|| {
            parameter
                .first("variable_declarator")
                .and_then(|declarator| declarator.child("name"))
        })?;
        let simple = matches!(*kind, "identifier" | "this")
            || kind.ends_with("_literal")
            || matches!(*kind, "true" | "false");
        if simple {
            replacements.push((name.text.clone(), argument.clone()));
        } else {
            let written = match parameter.child("type") {
                Some(written) => type_of_node(written).written(),
                None => {
                    let element = parameter.children.iter().find(|child| {
                        child.kind.ends_with("type") || child.kind == "type_identifier"
                    });
                    format!("{}[]", written_type(element))
                }
            };
            let local = fresh(&name.text, &mut taken);
            if local != name.text {
                replacements.push((name.text.clone(), local.clone()));
            }
            prelude.push(format!("{written} {local} = {argument};"));
        }
    }
    // The body's own locals keep their names unless the caller has them.
    let mut renamed: Vec<(String, String)> = Vec::new();
    for statement in statements {
        for local in declared_locals(statement) {
            let name = fresh(&local, &mut taken);
            if name != local && !renamed.iter().any(|(from, _)| *from == local) {
                renamed.push((local, name));
            }
        }
    }
    if into_return {
        // `return call(…);` becomes the body itself, returns and all.
        let mut lines = prelude;
        for body_statement in statements {
            let text = substituted(
                snapshot,
                method,
                body_statement,
                &replacements,
                &renamed,
                receiver.as_deref(),
                None,
            );
            lines.extend(text.lines().map(str::to_owned));
        }
        let base = statements
            .first()
            .map(|first| indentation(method.file, first.start.line))
            .unwrap_or_default();
        let text = lines
            .iter()
            .enumerate()
            .map(|(index, line)| {
                let stripped = line
                    .strip_prefix(base.as_str())
                    .unwrap_or(line.trim_start());
                if index == 0 {
                    stripped.to_owned()
                } else {
                    format!("{indent}{stripped}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Some(vec![Edit {
            start: statement.start,
            end: statement.end,
            text,
        }]);
    }
    // Returns inside branches give their value to a local the call then
    // stands for; a lone return at the end is the call itself.
    let only_last_returns = tail_returns.len() <= 1
        && tail_returns.first().is_none_or(|only| {
            statements
                .last()
                .is_some_and(|last| std::ptr::eq(*last, *only))
        });
    let returns_value = method
        .node
        .child("type")
        .is_some_and(|written| written.text != "void");
    let result_local = (!only_last_returns && returns_value)
        .then(|| fresh(&format!("{}Result", method.name.text), &mut taken));
    if let Some(local) = &result_local {
        let written = method
            .node
            .child("type")
            .map(type_of_node)
            .map(|written| written.written())?;
        prelude.push(format!("{written} {local};"));
    }
    let mut lines: Vec<String> = prelude;
    let mut result: Option<String> = result_local.clone();
    for (index, body_statement) in statements.iter().enumerate() {
        let text = substituted(
            snapshot,
            method,
            body_statement,
            &replacements,
            &renamed,
            receiver.as_deref(),
            (!only_last_returns).then_some((tail_returns, result_local.as_deref())),
        );
        if only_last_returns
            && index + 1 == statements.len()
            && body_statement.kind == "return_statement"
        {
            let returned = text
                .trim()
                .trim_start_matches("return")
                .trim()
                .trim_end_matches(';')
                .trim()
                .to_owned();
            if !returned.is_empty() {
                result = Some(returned);
            }
            continue;
        }
        lines.extend(text.lines().map(str::to_owned));
    }
    // Re-indented to the statement's place.
    let base = statements
        .first()
        .map(|first| indentation(method.file, first.start.line))
        .unwrap_or_default();
    let reindented: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let stripped = line
                .strip_prefix(base.as_str())
                .unwrap_or(line.trim_start());
            if index == 0 {
                stripped.to_owned()
            } else {
                format!("{indent}{stripped}")
            }
        })
        .collect();
    let mut edits = Vec::new();
    let standalone = statement.kind == "expression_statement"
        && statement
            .children
            .first()
            .is_some_and(|expression| expression.start == call.start && expression.end == call.end);
    if standalone {
        // jdtls adds the body's statements after the statement before the
        // call (the block's `{` where it is the first), written with a tab
        // per level, and puts what the call stands for in the call's place:
        // a call as it is, any other value in a variable of its own.
        let around = path_to(&file.tree, statement.start);
        let block = around
            .iter()
            .position(|node| std::ptr::eq(*node, statement))
            .and_then(|index| index.checked_sub(1))
            .map(|index| around[index])
            .filter(|node| matches!(node.kind.as_str(), "block" | "constructor_body"));
        let tail = result.and_then(|result| {
            if is_statement_expression(&result) {
                return Some(format!("{result};"));
            }
            if reindented.is_empty() {
                return None;
            }
            let written = method.node.child("type").map(type_of_node)?.written();
            let mut name = method.name.text.clone();
            let mut number = 0;
            while taken.contains(&name) {
                number += 1;
                name = format!("{}{number}", method.name.text);
            }
            Some(format!("{written} {name} = {result};"))
        });
        let Some(block) = block else {
            let mut text = reindented.join("\n");
            if let Some(tail) = tail {
                if !text.is_empty() {
                    text.push('\n');
                    text.push_str(&indent);
                }
                text.push_str(&tail);
            }
            edits.push(Edit {
                start: statement.start,
                end: statement.end,
                text,
            });
            return Some(edits);
        };
        let before = block
            .children
            .iter()
            .rfind(|child| child.end <= statement.start && !child.kind.ends_with("comment"))
            .map_or(
                Position {
                    line: block.start.line,
                    column: block.start.column + 1,
                },
                |previous| previous.end,
            );
        let depth = around
            .iter()
            .filter(|node| {
                matches!(
                    node.kind.as_str(),
                    "block"
                        | "constructor_body"
                        | "class_body"
                        | "enum_body_declarations"
                        | "interface_body"
                )
            })
            .count();
        let tabs = "\t".repeat(depth);
        let written: String = lines
            .iter()
            .map(|line| {
                let stripped = line
                    .strip_prefix(base.as_str())
                    .unwrap_or(line.trim_start());
                // The lines inside the body's own blocks: a tab a level.
                let width: usize = stripped
                    .chars()
                    .take_while(|character| character.is_whitespace())
                    .map(|character| if character == '\t' { 4 } else { 1 })
                    .sum();
                format!("\n{tabs}{}{}", "\t".repeat(width / 4), stripped.trim_start())
            })
            .collect();
        let inserted = Edit {
            start: before,
            end: before,
            text: written,
        };
        return Some(match tail {
            Some(tail) => covering(
                file,
                vec![
                    inserted,
                    Edit {
                        start: statement.start,
                        end: statement.end,
                        text: tail,
                    },
                ],
            ),
            None => vec![Edit {
                start: before,
                end: statement.end,
                text: inserted.text,
            }],
        });
    }
    let result = result?;
    if !reindented.is_empty() {
        edits.push(Edit {
            start: statement.start,
            end: statement.start,
            text: format!("{}\n{indent}", reindented.join("\n")),
        });
    }
    let simple = result
        .chars()
        .all(|character| character.is_alphanumeric() || "_.()".contains(character));
    edits.push(Edit {
        start: call.start,
        end: call.end,
        text: if simple {
            result
        } else {
            format!("({result})")
        },
    });
    Some(edits)
}

/// Whether an expression can stand as a statement: a call, an
/// assignment, an increment, a creation.
fn is_statement_expression(expression: &str) -> bool {
    let expression = expression.trim();
    expression.ends_with(')') && !expression.starts_with('(')
        || expression.contains('=') && !expression.contains("==")
        || expression.ends_with("++")
        || expression.ends_with("--")
}

/// A statement of the inlined method's body as the caller writes it: its
/// parameters as the arguments passed, its members through the call's
/// receiver.
fn substituted(
    snapshot: &Snapshot,
    method: &Found<'_>,
    statement: &Syn,
    replacements: &[(String, String)],
    renamed: &[(String, String)],
    receiver: Option<&str>,
    returning: Option<(&[&Syn], Option<&str>)>,
) -> String {
    let mut pieces: Vec<(Position, Position, String)> = Vec::new();
    // `return x;` in a branch: `result = x;`, or nothing for a void one.
    if let Some((returns, local)) = returning {
        for returned in returns {
            let inside = statement.start <= returned.start && returned.end <= statement.end;
            if !inside {
                continue;
            }
            let value = returned
                .children
                .iter()
                .find(|child| !matches!(child.kind.as_str(), "return" | ";"));
            match (local, value) {
                (Some(local), Some(value)) => {
                    pieces.push((returned.start, value.start, format!("{local} = ")));
                }
                _ => pieces.push((returned.start, returned.end, String::new())),
            }
        }
    }
    for node in statement.walk() {
        // `this` is the object the method was called on.
        if node.kind == "this" {
            if let Some(receiver) =
                receiver.filter(|receiver| !matches!(*receiver, "this" | "super"))
            {
                let simple = receiver
                    .chars()
                    .all(|character| character.is_alphanumeric() || "_.".contains(character));
                let receiver = if simple {
                    receiver.to_owned()
                } else {
                    format!("({receiver})")
                };
                pieces.push((node.start, node.end, receiver));
            }
            continue;
        }
        if node.kind != "identifier" {
            continue;
        }
        let Some(found) = snapshot.declaration_at(&method.file.uri, node.start) else {
            continue;
        };
        let local_of_body = found.file.uri == method.file.uri
            && method.node.start <= found.node.start
            && found.node.end <= method.node.end;
        if local_of_body
            && !matches!(
                found.node.kind.as_str(),
                "formal_parameter" | "spread_parameter"
            )
            && let Some((_, name)) = renamed.iter().find(|(from, _)| *from == node.text)
        {
            pieces.push((node.start, node.end, name.clone()));
            continue;
        }
        let is_parameter = matches!(
            found.node.kind.as_str(),
            "formal_parameter" | "spread_parameter"
        ) && path_to(&method.file.tree, found.node.start)
            .iter()
            .any(|around| std::ptr::eq(*around, method.node));
        if is_parameter {
            if let Some((_, argument)) = replacements.iter().find(|(name, _)| *name == node.text) {
                pieces.push((node.start, node.end, argument.clone()));
            }
            continue;
        }
        // An unqualified member of the method's type: through the receiver.
        let Some(receiver) = receiver else {
            continue;
        };
        let parent = path_to(statement, node.start).into_iter().rev().nth(1);
        let qualified = parent.is_some_and(|parent| {
            matches!(parent.kind.as_str(), "field_access" | "method_invocation")
                && parent
                    .child("object")
                    .is_some_and(|object| object.end <= node.start)
        });
        let is_member = matches!(
            found.node.kind.as_str(),
            "field_declaration" | "method_declaration" | "constant_declaration"
        ) && found.file.uri == method.file.uri;
        if is_member && !qualified {
            pieces.push((node.start, node.start, format!("{receiver}.")));
        }
    }
    apply(&statement.text, statement.start, pieces)
}

/// `text`, which starts at `origin`, with each piece's range replaced.
fn apply(text: &str, origin: Position, mut pieces: Vec<(Position, Position, String)>) -> String {
    pieces.sort_by_key(|(start, _, _)| std::cmp::Reverse(*start));
    let offset = |at: Position| -> usize {
        let mut line = origin.line;
        let mut column = origin.column;
        for (index, character) in text.char_indices() {
            if line == at.line && column >= at.column {
                return index;
            }
            if character == '\n' {
                line += 1;
                column = 0;
            } else {
                column += character.len_utf16() as u32;
            }
        }
        text.len()
    };
    let mut out = text.to_owned();
    for (start, end, replacement) in pieces {
        let (start, end) = (offset(start), offset(end));
        if start <= end && end <= out.len() {
            out.replace_range(start..end, &replacement);
        }
    }
    out
}
