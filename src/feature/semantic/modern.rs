//! What the Eclipse compiler (jdtls) reports of the declarations and
//! statements Java added from 14 on: records, sealed hierarchies, local
//! types, pattern variables and `switch` over patterns.
//!
//! Each rule reads the node it is asked of and speaks only where the
//! sources settle it; [`Snapshot::modern_rules`] is called from the one
//! walk of [`super::typerules`], and answers without work for a node of
//! any other kind.

use super::compiler::Report;
use super::rules::{error, signature_range};
use super::{FileView, Snapshot};
use crate::parser::Syn;

/// The modifiers a declaration writes, annotations left out.
fn keywords(declaration: &Syn) -> impl Iterator<Item = &str> {
    declaration
        .first("modifiers")
        .into_iter()
        .flat_map(|modifiers| modifiers.children.iter())
        .filter(|child| !child.kind.ends_with("annotation"))
        .map(|child| child.kind.as_str())
}

/// The components of a record, as its header writes them.
fn components(record: &Syn) -> Vec<&Syn> {
    record
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|child| matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter"))
                .collect()
        })
        .unwrap_or_default()
}

/// A parameter's type without its arguments and qualifier, with a `[]`
/// for each dimension: what two declarations of one type agree on.
fn erased(parameter: &Syn) -> Option<String> {
    let mut written = parameter.child("type")?;
    let mut dimensions = 0;
    loop {
        match written.kind.as_str() {
            "generic_type" => written = written.children.first()?,
            "scoped_type_identifier" => written = written.children.last()?,
            "array_type" => {
                dimensions += written.child("dimensions").map_or(1, |dims| dims.text.matches('[').count());
                written = written.child("element")?;
            }
            _ => break,
        }
    }
    if parameter.kind == "spread_parameter" {
        dimensions += 1;
    }
    if let Some(extended) = parameter.child("dimensions") {
        dimensions += extended.text.matches('[').count();
    }
    Some(format!("{}{}", written.text, "[]".repeat(dimensions)))
}

/// Whether the parameters of a constructor are those of the record's
/// header; `None` where a type is not written plainly enough to tell.
fn is_canonical(constructor: &Syn, header: &[&Syn]) -> Option<bool> {
    let parameters: Vec<&Syn> = constructor
        .child("parameters")
        .map(|parameters| {
            parameters
                .children
                .iter()
                .filter(|child| matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter"))
                .collect()
        })
        .unwrap_or_default();
    if parameters.len() != header.len() {
        return Some(false);
    }
    for (given, wanted) in parameters.iter().zip(header) {
        if erased(given)? != erased(wanted)? {
            return Some(false);
        }
    }
    Some(true)
}

impl Snapshot {
    /// What the compiler says of a record, a local type or a pattern, for
    /// the node a walk has come to.
    pub(super) fn modern_rules(
        &self,
        _file: &FileView,
        node: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        match node.kind.as_str() {
            "record_declaration" => {
                record_header(node, reports);
                local_type(node, ancestors, reports);
            }
            "enum_declaration" | "interface_declaration" => local_type(node, ancestors, reports),
            "constructor_declaration" => record_constructor(node, ancestors, reports),
            "compact_constructor_declaration" => compact_constructor(node, ancestors, reports),
            _ => {}
        }
    }
}

/// A component with a modifier or with dimensions after its name.
fn record_header(record: &Syn, reports: &mut Vec<Report>) {
    for component in components(record) {
        let Some(name) = component.child("name") else {
            continue;
        };
        if keywords(component).next().is_some() {
            reports.push(error(
                name.start,
                name.end,
                format!("A record component {} cannot have modifiers", name.text),
            ));
        }
        if component.child("dimensions").is_some() {
            reports.push(error(
                name.start,
                name.end,
                "Extended dimensions are illegal for a record component".to_owned(),
            ));
        }
    }
}

/// A record, enum or interface declared in a method's body: implicitly
/// static, and with fewer modifiers than a member has.
fn local_type(declaration: &Syn, ancestors: &[&Syn], reports: &mut Vec<Report>) {
    let Some(parent) = ancestors.last() else {
        return;
    };
    if matches!(parent.kind.as_str(), "program" | "class_body" | "interface_body" | "enum_body" | "enum_body_declarations" | "annotation_type_body") {
        return;
    }
    let Some(name) = declaration.child("name") else {
        return;
    };
    let (allowed, illegal): (&[&str], _) = match declaration.kind.as_str() {
        "record_declaration" => (&["final", "strictfp"], "the local record"),
        "enum_declaration" => (&[], "local enum"),
        _ => (&["abstract", "strictfp"], "the local interface"),
    };
    let mut modifiers = keywords(declaration).peekable();
    if modifiers.peek().is_none() {
        return;
    }
    let message = if modifiers.any(|modifier| modifier == "static") {
        format!("A local class or interface {} is implicitly static; cannot have explicit static declaration", name.text)
    } else if keywords(declaration).any(|modifier| !allowed.contains(&modifier) && matches!(modifier, "public" | "protected" | "private" | "final" | "abstract" | "strictfp")) {
        match declaration.kind.as_str() {
            "record_declaration" => format!("Illegal modifier for {illegal} {}; only final and strictfp are permitted", name.text),
            "enum_declaration" => format!("Illegal modifier for {illegal} {}; no explicit modifier is permitted", name.text),
            _ => format!("Illegal modifier for {illegal} {}; abstract and strictfp are the only modifiers allowed explicitly ", name.text),
        }
    } else {
        return;
    };
    reports.push(error(name.start, name.end, message));
}

/// The record a constructor is declared in.
fn record_of<'a>(ancestors: &[&'a Syn]) -> Option<&'a Syn> {
    match ancestors {
        [.., owner, body] if body.kind == "class_body" && owner.kind == "record_declaration" => Some(owner),
        _ => None,
    }
}

/// A constructor of a record: a canonical one names its parameters as the
/// components, any other starts with `this(…)`.
fn record_constructor(constructor: &Syn, ancestors: &[&Syn], reports: &mut Vec<Report>) {
    let Some(record) = record_of(ancestors) else {
        return;
    };
    let header = components(record);
    match is_canonical(constructor, &header) {
        Some(true) => {
            for (given, wanted) in components(constructor).into_iter().zip(&header) {
                if let (Some(name), Some(expected)) = (given.child("name"), wanted.child("name"))
                    && name.text != expected.text
                {
                    reports.push(error(
                        name.start,
                        name.end,
                        format!("Illegal parameter name {} in canonical constructor, expected {}, the corresponding component name", name.text, expected.text),
                    ));
                }
            }
        }
        Some(false) => {
            let calls_another = constructor
                .child("body")
                .and_then(|body| body.first("explicit_constructor_invocation"))
                .is_some();
            if !calls_another && let Some((start, end)) = signature_range(constructor) {
                reports.push(error(start, end, "A non-canonical constructor must invoke another constructor of the same class".to_owned()));
            }
        }
        None => {}
    }
}

/// A compact constructor that assigns a field: they are assigned for it.
fn compact_constructor(constructor: &Syn, ancestors: &[&Syn], reports: &mut Vec<Report>) {
    let Some(record) = record_of(ancestors) else {
        return;
    };
    let header = components(record);
    let Some(body) = constructor.child("body") else {
        return;
    };
    for assignment in body.walk().into_iter().filter(|node| node.kind == "assignment_expression") {
        let Some(target) = assignment.child("left").filter(|left| left.kind == "field_access") else {
            continue;
        };
        let is_this = target.child("object").is_some_and(|object| object.kind == "this");
        let Some(field) = target.child("field") else {
            continue;
        };
        if is_this && header.iter().any(|component| component.child("name").is_some_and(|name| name.text == field.text)) {
            reports.push(error(
                target.start,
                target.end,
                format!("Illegal explicit assignment of a final field {} in compact constructor", field.text),
            ));
        }
    }
}
