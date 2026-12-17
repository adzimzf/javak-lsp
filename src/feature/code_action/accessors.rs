use super::to_string::{FirstMember, capitalized, first_member, nesting_indent, selection_type};
use super::*;

// -------------------------------------------------------------- accessors

/// Getters and setters for the fields of the cursor's class that have
/// none, at the end of the class.
pub(super) fn generate_accessors(
    snapshot: &Snapshot,
    file: &FileView,
    at: Position,
) -> Vec<Action> {
    let Some((plan, insert)) = accessor_plan(snapshot, file, at) else {
        return Vec::new();
    };
    let getters: Vec<String> = plan
        .iter()
        .filter_map(|field| field.getter.clone())
        .collect();
    let setters: Vec<String> = plan
        .iter()
        .filter_map(|field| field.setter.clone())
        .collect();
    // jdtls lists the pair first.
    let mut actions = Vec::new();
    if !getters.is_empty() && !setters.is_empty() {
        let both: Vec<String> = getters.iter().chain(&setters).cloned().collect();
        actions.push(single(
            file,
            "Generate Getters and Setters",
            GENERATE_ACCESSORS,
            insert.edits(&both),
        ));
    }
    if !getters.is_empty() {
        actions.push(single(
            file,
            "Generate Getters",
            GENERATE_ACCESSORS,
            insert.edits(&getters),
        ));
    }
    if !setters.is_empty() {
        actions.push(single(
            file,
            "Generate Setters",
            GENERATE_ACCESSORS,
            insert.edits(&setters),
        ));
    }
    actions
}

/// The accessors one field lacks.
pub(super) struct FieldAccessors {
    /// Where the field's name is.
    pub(super) name_at: Position,
    pub(super) name: String,
    pub(super) getter: Option<String>,
    pub(super) setter: Option<String>,
}

/// Where generated methods go: after the class's last member (after its
/// `{` where it has none), or, for a cursor in no type, in front of its
/// first member.
pub(super) struct Insertion {
    after: Option<Position>,
    close: Position,
    before_first: Option<FirstMember>,
}

impl Insertion {
    pub(super) fn edits(&self, methods: &[String]) -> Vec<Edit> {
        if let Some(first) = &self.before_first {
            return vec![Edit {
                start: first.at,
                end: first.at,
                text: first.written(methods),
            }];
        }
        if let Some(after) = self.after {
            return vec![Edit {
                start: after,
                end: after,
                text: format!("\n\n{}", methods.join("\n\n")),
            }];
        }
        let at = Position {
            line: self.close.line,
            column: self.close.column.saturating_sub(1),
        };
        vec![Edit {
            start: at,
            end: at,
            text: format!(
                "\n{}\n",
                methods
                    .iter()
                    .map(|method| format!("\n{method}"))
                    .collect::<String>()
                    .trim_start_matches('\n')
            ),
        }]
    }
}

/// The getters and setters the fields of the cursor's class lack.
pub(super) fn accessor_plan(
    snapshot: &Snapshot,
    file: &FileView,
    at: Position,
) -> Option<(Vec<FieldAccessors>, Insertion)> {
    let class = selection_type(snapshot, file, at)?;
    if !matches!(
        class.node.kind.as_str(),
        "class_declaration" | "enum_declaration" | "record_declaration"
    ) {
        return None;
    }
    let members = members_of(class.node);
    // A record's components are its final fields.
    let components: Vec<(&Syn, &Syn)> = if class.node.kind == "record_declaration" {
        parameters_of(class.node)
            .into_iter()
            .filter_map(|component| Some((component, component.child("name")?)))
            .collect()
    } else {
        Vec::new()
    };
    // Each method by name, with the types of its parameters as written.
    let methods: Vec<(&str, Vec<String>)> = members
        .iter()
        .filter(|(member, _)| member.kind == "method_declaration")
        .map(|(member, named)| {
            let parameters = parameters_of(member)
                .iter()
                .map(|parameter| written_type(parameter.child("type")))
                .collect();
            (named.text.as_str(), parameters)
        })
        .collect();
    let has_method = |name: &str, parameters: &[&str]| {
        methods.iter().any(|(named, written)| {
            *named == name
                && written
                    .iter()
                    .map(String::as_str)
                    .eq(parameters.iter().copied())
        })
    };
    let body = class
        .node
        .children
        .iter()
        .find(|child| {
            matches!(
                child.kind.as_str(),
                "class_body" | "enum_body" | "record_declaration_body"
            )
        })
        .or_else(|| class.node.child("body"))?;
    let before_first = first_member(file, &class, at);
    // jdtls indents what it generates with a tab per level of nesting.
    let (indent, inner) = {
        let indent = nesting_indent(file, &class);
        let inner = format!("{indent}\t");
        (indent, inner)
    };
    let after = if class.node.kind == "class_declaration" {
        members.last().map(|(member, _)| member.end).or_else(|| {
            let open = body.start;
            Some(Position {
                line: open.line,
                column: open.column + 1,
            })
        })
    } else {
        None
    };
    let mut plan = Vec::new();
    for (member, named) in members.iter().chain(&components) {
        let component = member.kind == "formal_parameter";
        if member.kind != "field_declaration" && !component {
            continue;
        }
        let modifiers = member
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        let is_static = modifiers.split_whitespace().any(|word| word == "static");
        let is_final = component || modifiers.split_whitespace().any(|word| word == "final");
        let written = written_type(member.child("type"));
        if written.is_empty() {
            continue;
        }
        let names = AccessorNames::of(&named.text, written == "boolean", is_static && is_final);
        let statically = if is_static { "static " } else { "" };
        let holder = if is_static {
            class.name.text.clone()
        } else {
            "this".to_owned()
        };
        // A boolean's getter is found under `is…`, else under `get…`.
        let has_getter =
            has_method(&names.getter, &[]) || (written == "boolean" && has_method(&names.get, &[]));
        let generate_getter = !has_getter;
        let generate_setter = !is_final && !has_method(&names.setter, &[written.as_str()]);
        plan.push(FieldAccessors {
            name_at: named.start,
            name: named.text.clone(),
            getter: generate_getter.then(|| {
                format!(
                    "{indent}public {statically}{written} {}() {{\n{inner}return {};\n{indent}}}",
                    names.getter, named.text
                )
            }),
            setter: generate_setter.then(|| {
                format!(
                    "{indent}public {statically}void {}({written} {name}) {{\n{inner}{holder}.{name} = {name};\n{indent}}}",
                    names.setter,
                    name = named.text
                )
            }),
        });
    }
    Some((
        plan,
        Insertion {
            after,
            close: body.end,
            before_first,
        },
    ))
}

/// A field's type as written, its spaces gone.
pub(super) fn written_type(written: Option<&Syn>) -> String {
    written
        .map(|written| {
            written
                .text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default()
}

/// The accessors JDT names for a field: `getName`/`setName`, `isDone`
/// for a boolean (`isDone` again for one already named so), and a
/// constant's words joined (`MAX_SIZE` → `getMaxSize`).
struct AccessorNames {
    pub(super) getter: String,
    /// A boolean's getter under `get…`, which JDT also takes for one.
    pub(super) get: String,
    pub(super) setter: String,
}

impl AccessorNames {
    pub(super) fn of(field: &str, boolean: bool, constant: bool) -> Self {
        let base = if constant {
            field
                .split('_')
                .filter(|word| !word.is_empty())
                .map(|word| capitalized(&word.to_lowercase()))
                .collect::<String>()
        } else {
            let stripped = field.strip_prefix("is").filter(|rest| {
                boolean && rest.starts_with(|character: char| character.is_uppercase())
            });
            capitalized(stripped.unwrap_or(field))
        };
        AccessorNames {
            getter: if boolean {
                format!("is{base}")
            } else {
                format!("get{base}")
            },
            get: format!("get{base}"),
            setter: format!("set{base}"),
        }
    }
}
