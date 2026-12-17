use super::*;

// ------------------------------------------------------------ final where possible

/// `final` on each field, parameter and local that is given its value
/// once and never again, as JDT's "final where possible" clean-up finds
/// them; none where there is nothing to change.
pub(super) fn change_to_final(snapshot: &Snapshot, file: &FileView) -> Option<Action> {
    let edits = one_per_declaration(final_candidates(snapshot, file, None));
    // JDT's clean-up leaves a file with errors alone.
    (!edits.is_empty() && !imports::has_errors(snapshot, file)).then(|| {
        document(
            file,
            "Change modifiers to final where possible",
            FINAL_MODIFIERS,
            covering(file, edits),
            Form::Document,
        )
    })
}

/// `Add final modifier for 'x'` in the declaration of a variable that can
/// be final: the declaration the cursor is in, up to its statement or
/// member. A declaration of several names is `Change modifiers to final`.
pub(super) fn add_final_here(
    snapshot: &Snapshot,
    file: &FileView,
    path: &[&Syn],
    selection: &assists::Selection,
) -> Option<Action> {
    // The declaration around the cursor, looked for up to the statement or
    // member it is in: a variable first, else a field's or a statement's.
    let mut declaration: Option<(&Syn, Vec<String>)> = None;
    for node in path.iter().rev() {
        match node.kind.as_str() {
            "variable_declarator" => {
                let name = node.child("name")?;
                // A field's or a local's declarator stands for that one name.
                declaration = Some((node, vec![name.text.clone()]));
                break;
            }
            "formal_parameter" | "catch_formal_parameter" | "spread_parameter" => {
                let name = node.child("name").or_else(|| {
                    node.first("variable_declarator")
                        .and_then(|declarator| declarator.child("name"))
                })?;
                declaration = Some((node, vec![name.text.clone()]));
                break;
            }
            "field_declaration" | "local_variable_declaration" => {
                let names = node
                    .all("variable_declarator")
                    .filter_map(|declarator| declarator.child("name"))
                    .map(|name| name.text.clone())
                    .collect();
                declaration = Some((node, names));
                break;
            }
            kind if is_statement_or_member(kind) => break,
            _ => {}
        }
    }
    let (declaration, names) = declaration?;
    // A declaration of a type nothing declares is one JDT cannot read.
    let written = declaration.child("type").or_else(|| {
        path.iter()
            .rev()
            .find(|node| {
                matches!(
                    node.kind.as_str(),
                    "local_variable_declaration" | "field_declaration"
                )
            })
            .and_then(|around| around.child("type"))
    });
    if written.is_some_and(|written| {
        written.kind == "type_identifier"
            && snapshot.declaration_at(&file.uri, written.start).is_none()
    }) {
        return None;
    }
    let mut edits = one_per_declaration(
        final_candidates(snapshot, file, Some(declaration))
            .into_iter()
            .filter(|candidate| {
                declaration.start <= candidate.name && candidate.name < declaration.end
            })
            .collect(),
    );
    if edits.is_empty() {
        return None;
    }
    let title = match names.as_slice() {
        [only] => format!("Add final modifier for '{only}'"),
        _ => "Change modifiers to final".to_owned(),
    };
    // jdtls writes ` final` once more where the selection covers a field's
    // type and its name (recorded: `$0String name$1` is ` final final`,
    // a selection of the name or of the value alone is ` final`).
    let covers_type_and_name = !selection.is_empty()
        && written.is_some_and(|written| selection.start <= written.start)
        && declaration
            .first("variable_declarator")
            .unwrap_or(declaration)
            .child("name")
            .is_some_and(|name| name.end <= selection.end);
    if covers_type_and_name {
        for edit in edits.iter_mut().filter(|edit| edit.text == " final") {
            edit.text = " final final".to_owned();
        }
    }
    Some(document(file, title, QUICK_ASSIST, edits, Form::Document))
}

/// A statement or a member of a type: where the search for the
/// declaration around the cursor stops.
pub(super) fn is_statement_or_member(kind: &str) -> bool {
    kind.ends_with("_statement")
        || matches!(
            kind,
            "block"
                | "local_variable_declaration"
                | "field_declaration"
                | "method_declaration"
                | "constructor_declaration"
                | "compact_constructor_declaration"
                | "static_initializer"
                | "enum_constant"
                | "constant_declaration"
                | "annotation_type_element_declaration"
                | "class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "record_declaration"
                | "annotation_type_declaration"
                | "explicit_constructor_invocation"
                | "switch_block_statement_group"
        )
}

/// A variable that can be made final, and the edit that makes it so.
pub(super) struct FinalCandidate {
    pub(super) name: Position,
    pub(super) edit: Edit,
}

/// Every variable of `file` that can be final, or only those declared in
/// `within`.
///
/// Asked of one declaration (`within`), a private field never written
/// takes it as JDT's quick assist offers it, initialized or not, static or
/// not; the clean-up of the whole file wants it initialized and not static.
pub(super) fn final_candidates(
    snapshot: &Snapshot,
    file: &FileView,
    within: Option<&Syn>,
) -> Vec<FinalCandidate> {
    let lenient = within.is_some();
    let mut candidates = Vec::new();
    let says = |node: &Syn, word: &str| {
        node.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .text
                .split_whitespace()
                .any(|written| written == word)
        })
    };
    // Where a name is written after its declaration.
    let writes_of = |name: &Syn| -> Option<Vec<Position>> {
        let found = snapshot.declaration_at(&file.uri, name.start)?;
        Some(
            snapshot
                .uses_in(&found, Some(&file.uri))
                .into_iter()
                .filter(|(_, at)| *at != name.start)
                .filter(|(_, at)| {
                    highlight::shown(file, *at, false).is_some_and(|shown| shown.write)
                })
                .map(|(_, at)| at)
                .collect(),
        )
    };
    let nodes = match within {
        // The declaration, or the one it is a declarator of.
        Some(within) => path_to(&file.tree, within.start)
            .into_iter()
            .filter(|node| node.start <= within.start && within.end <= node.end)
            .rev()
            .take(3)
            .chain(within.walk())
            .collect::<Vec<_>>(),
        None => file.tree.walk().into_iter().collect(),
    };
    for node in nodes {
        let excluded = says(node, "final") || says(node, "volatile") || says(node, "transient");
        let (names, type_node): (Vec<&Syn>, Option<&Syn>) = match node.kind.as_str() {
            "field_declaration" | "local_variable_declaration" => (
                node.all("variable_declarator")
                    .filter_map(|declarator| declarator.child("name"))
                    .collect(),
                node.child("type"),
            ),
            "formal_parameter" | "catch_formal_parameter" => (
                node.child("name")
                    .or_else(|| {
                        node.first("variable_declarator")
                            .and_then(|declarator| declarator.child("name"))
                    })
                    .into_iter()
                    .collect(),
                node.child("type").or_else(|| node.first("catch_type")),
            ),
            "enhanced_for_statement" => {
                (node.child("name").into_iter().collect(), node.child("type"))
            }
            _ => continue,
        };
        if excluded || names.is_empty() {
            continue;
        }
        let Some(type_node) = type_node else {
            continue;
        };
        // A multi-catch parameter is final already, and JDT adds nothing.
        if node.kind == "catch_formal_parameter" && type_node.text.contains('|') {
            continue;
        }
        // `var` would need its type written out to take a modifier the
        // same way; JDT still adds `final` before it.
        let parent = path_to(&file.tree, node.start).into_iter().rev().nth(1);
        let parent_kind = parent
            .map(|parent| parent.kind.as_str())
            .unwrap_or_default();
        // A record's components are not variables of a body.
        if node.kind == "formal_parameter" {
            let around = path_to(&file.tree, node.start);
            let record_component = around
                .iter()
                .position(|candidate| std::ptr::eq(*candidate, node))
                .and_then(|index| index.checked_sub(2))
                .is_some_and(|index| around[index].kind == "record_declaration");
            if record_component {
                continue;
            }
        }
        if node.kind == "formal_parameter" {
            // A method's parameter only where the method has a body.
            if parent_kind == "formal_parameters" {
                let callable = path_to(&file.tree, node.start).into_iter().rev().nth(2);
                let bodiless = callable.is_some_and(|callable| {
                    matches!(
                        callable.kind.as_str(),
                        "method_declaration" | "constructor_declaration"
                    ) && callable.child("body").is_none()
                        || callable.kind == "record_declaration"
                });
                if bodiless {
                    continue;
                }
            } else if parent_kind != "inferred_parameters" {
                // A record's components are not variables of a body.
                if parent_kind == "record_declaration" {
                    continue;
                }
            }
        }
        // `for (int i = 0, j = 0; …)` cannot take it either way.
        if node.kind == "local_variable_declaration"
            && parent_kind == "for_statement"
            && names.len() > 1
        {
            continue;
        }
        if node.kind == "field_declaration" {
            if !says(node, "private") || says(node, "static") && !lenient {
                continue;
            }
            let in_record_or_interface =
                parent.is_some_and(|parent| parent.kind == "interface_body");
            if in_record_or_interface {
                continue;
            }
        }
        for name in names {
            let Some(writes) = writes_of(name) else {
                continue;
            };
            let can = if node.kind == "field_declaration" {
                let initialized = name_initializer(node, name).is_some();
                if writes.is_empty() {
                    initialized || lenient
                } else {
                    !initialized && field_written_once_per_constructor(file, node, name, &writes)
                }
            } else {
                writes.is_empty()
            };
            if can {
                candidates.push(FinalCandidate {
                    name: name.start,
                    edit: final_edit(node, type_node),
                });
            }
        }
    }
    candidates
}

/// The edit that makes `declaration` final: ` final` after the last keyword
/// of a field's modifiers, else `final ` in front of the type.
fn final_edit(declaration: &Syn, type_node: &Syn) -> Edit {
    let keyword_end = (declaration.kind == "field_declaration")
        .then(|| declaration.first("modifiers"))
        .flatten()
        .and_then(|modifiers| {
            modifiers
                .children
                .iter()
                .rfind(|modifier| !modifier.kind.ends_with("annotation"))
        })
        .map(|keyword| keyword.end);
    match keyword_end {
        Some(end) => Edit {
            start: end,
            end,
            text: " final".to_owned(),
        },
        None => Edit {
            start: type_node.start,
            end: type_node.start,
            text: "final ".to_owned(),
        },
    }
}

/// One `final` per declaration, however many of its names can take it.
pub(super) fn one_per_declaration(candidates: Vec<FinalCandidate>) -> Vec<Edit> {
    let mut edits: Vec<Edit> = Vec::new();
    for candidate in candidates {
        if !edits.iter().any(|edit| edit.start == candidate.edit.start) {
            edits.push(candidate.edit);
        }
    }
    edits
}

/// Whether a field without an initializer is given its value once in each
/// constructor of its class, and never elsewhere: each write a statement
/// of its own at the top of a constructor without a `return`, not read
/// before it there, each constructor writing it or calling one that does.
fn field_written_once_per_constructor(
    file: &FileView,
    field: &Syn,
    name: &Syn,
    writes: &[Position],
) -> bool {
    let Some(class_body) = path_to(&file.tree, field.start).into_iter().rev().nth(1) else {
        return false;
    };
    let constructors: Vec<&Syn> = class_body
        .children
        .iter()
        .filter(|child| child.kind == "constructor_declaration")
        .collect();
    let mut writing: Vec<&Syn> = Vec::new();
    for write in writes {
        let path = path_to(&file.tree, *write);
        // `name = …;` or `this.name = …;` straight in a constructor's body.
        let Some(assignment_index) = path
            .iter()
            .rposition(|node| node.kind == "assignment_expression")
        else {
            return false;
        };
        let [.., constructor, body, statement] = &path[..assignment_index] else {
            return false;
        };
        if statement.kind != "expression_statement"
            || body.kind != "constructor_body"
            || constructor.kind != "constructor_declaration"
        {
            return false;
        }
        if !constructors
            .iter()
            .any(|own| std::ptr::eq(*own, *constructor))
        {
            return false;
        }
        if writing.iter().any(|seen| std::ptr::eq(*seen, *constructor)) {
            return false;
        }
        if constructor
            .walk()
            .into_iter()
            .any(|node| node.kind == "return_statement")
        {
            return false;
        }
        let read_before = constructor
            .walk()
            .into_iter()
            .any(|node| node.kind == "identifier" && node.text == name.text && node.start < *write);
        if read_before {
            return false;
        }
        writing.push(constructor);
    }
    // `this(…)` as the first statement: the constructor it calls.
    let delegate = |constructor: &Syn| -> Option<usize> {
        let body = constructor.child("body")?;
        let first = body.children.iter().find(|child| {
            !matches!(
                child.kind.as_str(),
                "{" | "}" | "line_comment" | "block_comment"
            )
        })?;
        if first.kind != "explicit_constructor_invocation"
            || !first
                .children
                .first()
                .is_some_and(|called| called.kind == "this")
        {
            return None;
        }
        let arguments = first.child("arguments").map_or(0, |arguments| {
            arguments
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
                .count()
        });
        // Overloads told apart by their number of parameters.
        constructors
            .iter()
            .position(|other| parameters_of(other).len() == arguments)
    };
    let calls_writing = |start: &Syn| -> bool {
        let mut current = start;
        let mut visited = vec![current.start];
        while let Some(next) = delegate(current) {
            let next = constructors[next];
            if writing.iter().any(|seen| std::ptr::eq(*seen, next)) {
                return true;
            }
            if visited.contains(&next.start) {
                return false;
            }
            visited.push(next.start);
            current = next;
        }
        false
    };
    if writing.iter().any(|constructor| calls_writing(constructor)) {
        return false;
    }
    let all_covered = constructors.iter().all(|constructor| {
        writing.iter().any(|seen| std::ptr::eq(*seen, *constructor)) || calls_writing(constructor)
    });
    // A lambda in a field's initializer that names it would read it unset.
    let lambda_uses = class_body
        .children
        .iter()
        .filter(|child| child.kind == "field_declaration")
        .any(|declaration| {
            declaration.walk().into_iter().any(|node| {
                node.kind == "lambda_expression"
                    && node
                        .walk()
                        .into_iter()
                        .any(|inner| inner.kind == "identifier" && inner.text == name.text)
            })
        });
    all_covered && !lambda_uses
}

fn name_initializer<'a>(declaration: &'a Syn, name: &Syn) -> Option<&'a Syn> {
    declaration
        .all("variable_declarator")
        .find(|declarator| {
            declarator
                .child("name")
                .is_some_and(|named| named.start == name.start)
        })?
        .child("value")
}
