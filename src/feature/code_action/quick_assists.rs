use super::organize::import_order_key;
use super::*;

// ---------------------------------------------------------------- javadoc

/// The member around the cursor (a method, a constructor, a field, a type),
/// if it has no javadoc: a template above it.
pub(super) fn add_javadoc(snapshot: &Snapshot, file: &FileView, path: &[&Syn]) -> Option<Action> {
    let (index, member) = path.iter().enumerate().rev().find(|(_, node)| {
        matches!(
            node.kind.as_str(),
            "method_declaration"
                | "constructor_declaration"
                | "field_declaration"
                | "constant_declaration"
        ) || is_type_declaration(node)
    })?;
    let parent = index.checked_sub(1).map(|at| path[at])?;
    let position = parent
        .children
        .iter()
        .position(|child| std::ptr::eq(child, *member))?;
    let documented = parent.children[..position]
        .iter()
        .rev()
        .take_while(|previous| matches!(previous.kind.as_str(), "block_comment" | "line_comment"))
        .any(|previous| previous.text.starts_with("/**"));
    if documented {
        return None;
    }
    let indent = indentation(file, member.start.line);
    let is_method = matches!(
        member.kind.as_str(),
        "method_declaration" | "constructor_declaration"
    );
    // The lines after the opening: a type's name, then the tags.
    let mut tags = Vec::new();
    if is_method {
        for parameter in member
            .child("type_parameters")
            .into_iter()
            .flat_map(|parameters| parameters.all("type_parameter"))
        {
            if let Some(name) = parameter.first("type_identifier") {
                tags.push(format!("@param <{}>", name.text));
            }
        }
    }
    if is_method || member.kind == "record_declaration" {
        for parameter in parameters_of(member) {
            let name = parameter.child("name").or_else(|| {
                parameter
                    .first("variable_declarator")
                    .and_then(|declarator| declarator.child("name"))
            });
            if let Some(name) = name {
                tags.push(format!("@param {}", name.text));
            }
        }
    }
    if is_method {
        let returns_void = member
            .child("type")
            .is_none_or(|written| written.text == "void");
        if member.kind == "method_declaration" && !returns_void {
            tags.push("@return".to_owned());
        }
        if let Some(throws) = member.first("throws") {
            for thrown in throws.children.iter().filter(|child| {
                child.kind.ends_with("type_identifier") || child.kind == "generic_type"
            }) {
                tags.push(format!("@throws {}", thrown.text));
            }
        }
    }
    // A method that overrides another is documented as jdtls's template
    // for one does: a reference to what it overrides.
    let overridden = (member.kind == "method_declaration")
        .then(|| see_overridden(snapshot, file, member))
        .flatten();
    let mut lines = vec!["/**".to_owned()];
    if let Some(see) = overridden {
        lines[0] = "/** (non-Javadoc)".to_owned();
        lines.push(format!("{indent} * @see {see}"));
    } else if is_type_declaration(member) {
        let name = member.child("name").map(|name| name.text.as_str());
        lines.push(format!("{indent} * {}", name.unwrap_or_default()));
    } else if tags.is_empty() {
        // A method's template has a space after the star, a field's not.
        lines.push(format!("{indent} *{}", if is_method { " " } else { "" }));
    }
    if lines.len() == 1 || !lines[0].contains("non-Javadoc") {
        lines.extend(tags.iter().map(|tag| format!("{indent} * {tag}")));
    }
    lines.push(format!("{indent} */"));
    // jdtls puts the comment where the member starts, and the member's
    // indentation after it.
    let text = format!("{}\n{indent}", lines.join("\n"));
    Some(document(
        file,
        "Add Javadoc comment",
        QUICK_ASSIST,
        vec![Edit {
            start: member.start,
            end: member.start,
            text,
        }],
        Form::DocumentBare,
    ))
}

/// `pkg.Type#name(pkg.Param, int[])`: the method `method` overrides, as the
/// `@see` of its comment names it.
fn see_overridden(snapshot: &Snapshot, file: &FileView, method: &Syn) -> Option<String> {
    let name = method.child("name")?;
    let found = snapshot.declaration_at(&file.uri, name.start)?;
    let above = snapshot.overridden_once(&found)?;
    let owner_type = snapshot.owner_of(&above)?;
    let owner = snapshot.qualified_type_name(owner_type.file, owner_type.node);
    let parameters: Vec<String> = snapshot
        .parameters_written(&above)
        .iter()
        .map(|written| {
            // `Type name` as written: the type, erased, as a qualified name.
            let declared = written.rsplit_once(' ').map_or(written.as_str(), |(t, _)| t);
            let spread = declared.ends_with("...");
            let declared = declared.trim_end_matches("...");
            let base = declared.split(['<', '[']).next().unwrap_or(declared).trim();
            let arrays = declared.matches("[]").count() + usize::from(spread);
            let qualified = snapshot.type_named(base, above.file).map_or_else(
                || base.to_owned(),
                |found| snapshot.qualified_type_name(found.file, found.node),
            );
            format!("{qualified}{}", "[]".repeat(arrays))
        })
        .collect();
    Some(format!("{owner}#{}({})", name.text, parameters.join(", ")))
}

// ---------------------------------------------------------- static import

/// `Validate.isTrue(…)` at `isTrue`: imported statically, the qualifier
/// dropped here or everywhere in the file.
pub(super) fn static_import(snapshot: &Snapshot, file: &FileView, path: &[&Syn]) -> Vec<Action> {
    let Some(name) = path.last().filter(|node| node.kind == "identifier") else {
        return Vec::new();
    };
    let Some(access) = path.iter().rev().nth(1).filter(|node| {
        matches!(node.kind.as_str(), "method_invocation" | "field_access")
            && node
                .child(if node.kind == "method_invocation" {
                    "name"
                } else {
                    "field"
                })
                .is_some_and(|named| named.start == name.start)
    }) else {
        return Vec::new();
    };
    let Some(qualifier) = access.child("object") else {
        return Vec::new();
    };
    let Some(owner) = qualifier_type(snapshot, file, qualifier) else {
        return Vec::new();
    };
    let Some(member) = snapshot.declaration_at(&file.uri, name.start) else {
        return Vec::new();
    };
    let is_static = member.node.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .text
            .split_whitespace()
            .any(|word| word == "static")
    }) || matches!(
        member.node.kind.as_str(),
        "enum_constant" | "constant_declaration"
    );
    if !is_static {
        return Vec::new();
    }
    let qualified = snapshot.qualified_type_name(owner.file, owner.node);
    let import = format!("{qualified}.{}", name.text);
    let already = imports(file).iter().any(|existing| {
        existing.is_static
            && (existing.name == import || existing.wildcard && existing.name == qualified)
    });
    let import_edit = (!already).then(|| added_static_import(file, &import));
    // Each `Owner.member` this access names.
    let drop_qualifier = |access: &Syn| -> Option<Edit> {
        let qualifier = access.child("object")?;
        let named = access.child(if access.kind == "method_invocation" {
            "name"
        } else {
            "field"
        })?;
        Some(Edit {
            start: qualifier.start,
            end: named.start,
            text: String::new(),
        })
    };
    let mut here: Vec<Edit> = import_edit.iter().cloned().collect();
    here.extend(drop_qualifier(access));
    let mut everywhere: Vec<Edit> = import_edit.into_iter().collect();
    for node in file.tree.walk() {
        let matches = matches!(node.kind.as_str(), "method_invocation" | "field_access")
            && node
                .child(if node.kind == "method_invocation" {
                    "name"
                } else {
                    "field"
                })
                .is_some_and(|named| {
                    named.text == name.text
                        && snapshot
                            .declaration_at(&file.uri, named.start)
                            .is_some_and(|found| {
                                found.file.uri == member.file.uri
                                    && found.selection() == member.selection()
                            })
                })
            && node
                .child("object")
                .and_then(|object| qualifier_type(snapshot, file, object))
                .is_some_and(|other| {
                    other.file.uri == owner.file.uri && other.name.start == owner.name.start
                });
        if matches {
            everywhere.extend(drop_qualifier(node));
        }
    }
    vec![
        document(
            file,
            "Convert to static import",
            REFACTOR,
            covering(file, here),
            Form::Document,
        ),
        document(
            file,
            "Convert to static import (replace all occurrences)",
            REFACTOR,
            covering(file, everywhere),
            Form::Document,
        ),
    ]
}

/// The type a qualifier names, where it names one rather than a value.
fn qualifier_type<'a>(
    snapshot: &'a Snapshot,
    file: &'a FileView,
    qualifier: &Syn,
) -> Option<Found<'a>> {
    let found = snapshot.declaration_at(&file.uri, qualifier.end)?;
    (is_type_declaration(found.node) && found.name.text == last_name(&qualifier.text))
        .then_some(found)
}

fn last_name(dotted: &str) -> &str {
    dotted.rsplit('.').next().unwrap_or(dotted).trim()
}

/// The import a conversion to a static import adds. Where the file has no
/// static import yet, jdtls writes it after the last import of the group its
/// name belongs to (`java`, `javax`, `org`, `com`, the rest), a blank line
/// below that group; else, or where the file has no import of the group,
/// where it sorts ([`added_import`]).
fn added_static_import(file: &FileView, import: &str) -> Edit {
    let line = format!("import static {import};");
    let declarations: Vec<&Syn> = file.tree.all("import_declaration").collect();
    let is_static = |declaration: &Syn| {
        let mut words = declaration.text.split_whitespace();
        words.next();
        words.next() == Some("static")
    };
    if !declarations.iter().any(|declaration| is_static(declaration)) {
        let group = import_order_key(&format!("import {import};")).0;
        let last = declarations
            .iter()
            .rfind(|declaration| import_order_key(&declaration.text).0 == group);
        if let Some(last) = last {
            return Edit {
                start: last.end,
                end: last.end,
                text: format!("\n\n{line}"),
            };
        }
    }
    added_import(file, &line)
}

/// An import added where it sorts among the file's imports, or after the
/// package declaration where there are none.
pub(super) fn added_import(file: &FileView, line: &str) -> Edit {
    let declarations: Vec<&Syn> = file.tree.all("import_declaration").collect();
    let before = declarations
        .iter()
        .find(|existing| import_order_key(&existing.text) > import_order_key(line));
    match (before, declarations.last()) {
        (Some(before), _) => Edit {
            start: line_start(before.start.line),
            end: line_start(before.start.line),
            text: format!("{line}\n"),
        },
        (None, Some(last)) => Edit {
            start: last.end,
            end: last.end,
            text: format!("\n{line}"),
        },
        (None, None) => {
            let after = file
                .tree
                .first("package_declaration")
                .map_or(Position { line: 0, column: 0 }, |package| package.end);
            Edit {
                start: after,
                end: after,
                text: format!("\n\n{line}"),
            }
        }
    }
}
