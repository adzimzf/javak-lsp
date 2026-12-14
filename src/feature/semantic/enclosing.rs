//! What the Eclipse compiler (jdtls) says of inner classes and the
//! instances that enclose them: `Outer.this` where no `Outer` encloses the
//! code, `x.new Nested()` of a static or unknown member type, a top-level
//! class extending an inner one, and the static members an inner class may
//! not declare before Java 16.
//!
//! Each rule speaks only where the types are member types the sources
//! declare, named as the compiler names them (`Outer.Inner`): a local, an
//! anonymous or a generic type in the way leaves it quiet.

use super::compiler::Report;
use super::rules::{error, modifiers_say};
use super::{FileView, Found, Snapshot, is_type_declaration, path_to, type_of_node};
use crate::parser::{Position, Syn};

/// The bodies a type declaration holds its member types in.
const BODIES: &[&str] = &[
    "class_body",
    "interface_body",
    "enum_body",
    "enum_body_declarations",
    "annotation_type_body",
];

/// The Java level from which an inner class may declare static members
/// and member interfaces, enums and annotations (JEP 395).
const STATIC_MEMBERS_IN_INNER_CLASSES: u32 = 16;

/// The name the compiler gives the member type `path` ends at, its outer
/// types first (`Outer.Inner`): `None` where a type on the way is local,
/// anonymous or generic.
fn member_name(path: &[&Syn]) -> Option<String> {
    let mut names = Vec::new();
    for node in path {
        if is_type_declaration(node) {
            if node.child("type_parameters").is_some() {
                return None;
            }
            names.push(node.child("name")?.text.clone());
        } else if node.kind != "program" && !BODIES.contains(&node.kind.as_str()) {
            return None;
        }
    }
    (!names.is_empty()).then(|| names.join("."))
}

/// Whether the type declaration `path` ends at is static where it is: a
/// top-level type, an interface, enum, record or annotation, a class
/// declared `static` or as a member of an interface.
fn is_static_type(path: &[&Syn]) -> bool {
    let Some((declaration, above)) = path.split_last() else {
        return true;
    };
    declaration.kind != "class_declaration"
        || modifiers_say(declaration, "static")
        || above.last().is_none_or(|parent| {
            matches!(
                parent.kind.as_str(),
                "program" | "interface_body" | "annotation_type_body"
            )
        })
}

/// Whether the declaration `path` ends at is an inner member class: a
/// class member of a class that is not static.
fn is_inner_member(path: &[&Syn]) -> bool {
    path.len() >= 2
        && path[path.len() - 1].kind == "class_declaration"
        && matches!(
            path[path.len() - 2].kind.as_str(),
            "class_body" | "enum_body_declarations"
        )
        && !is_static_type(path)
}

/// The path from the root of a declaration's file to the declaration.
fn path_of<'a>(found: &Found<'a>) -> Vec<&'a Syn> {
    let mut path = path_to(&found.file.tree, found.name.start);
    if let Some(at) = path.iter().position(|node| std::ptr::eq(*node, found.node)) {
        path.truncate(at + 1);
    }
    path
}

/// The member type called `name` a type declaration declares itself.
fn member_type<'a>(declaration: &'a Syn, name: &str) -> Option<(&'a Syn, &'a Syn)> {
    let body = declaration.child("body")?;
    let bodies = std::iter::once(body).chain(body.first("enum_body_declarations"));
    for body in bodies {
        for member in &body.children {
            if is_type_declaration(member)
                && member.child("name").is_some_and(|named| named.text == name)
            {
                return Some((body, member));
            }
        }
    }
    None
}

impl Snapshot {
    /// What the compiler says of an inner class or an enclosing instance,
    /// for the node a walk has come to.
    pub(super) fn enclosing_rules(
        &self,
        file: &FileView,
        node: &Syn,
        ancestors: &[&Syn],
        reports: &mut Vec<Report>,
    ) {
        match node.kind.as_str() {
            "static_initializer"
            | "interface_declaration"
            | "enum_declaration"
            | "annotation_type_declaration" => {
                reports.extend(self.static_member_of_inner(node, ancestors));
            }
            "field_access" => reports.extend(qualified_this(node, ancestors)),
            "object_creation_expression" => {
                reports.extend(self.qualified_creation(file, node));
            }
            "class_declaration" => {
                reports.extend(self.subclass_without_outer(file, node, ancestors))
            }
            _ => {}
        }
    }

    /// A static initializer, a member interface, enum or annotation of an
    /// inner class, below Java 16.
    fn static_member_of_inner(&self, node: &Syn, ancestors: &[&Syn]) -> Option<Report> {
        if self.source_level() >= STATIC_MEMBERS_IN_INNER_CLASSES {
            return None;
        }
        let (body, owner_path) = ancestors.split_last()?;
        if body.kind != "class_body" || !is_inner_member(owner_path) {
            return None;
        }
        let owner = member_name(owner_path)?;
        if node.kind == "static_initializer" {
            // On the `{` of its block.
            let block = node.first("block")?;
            let end = Position {
                line: block.start.line,
                column: block.start.column + 1,
            };
            return Some(error(
                block.start,
                end,
                format!("Cannot define static initializer in inner type {owner}"),
            ));
        }
        let name = node.child("name")?;
        let message = match node.kind.as_str() {
            "enum_declaration" => format!(
                "The member enum {} must be defined inside a static member type",
                name.text
            ),
            kind => format!(
                "The member {} {} can only be defined inside a top-level class or interface or in a static context",
                if kind == "interface_declaration" {
                    "interface"
                } else {
                    "annotation"
                },
                name.text
            ),
        };
        Some(error(name.start, name.end, message))
    }

    /// `outer.new Nested()` where `Nested` is a static member type of the
    /// type of `outer`, and `text.new Inner()` where that type has no
    /// member type `Inner`.
    fn qualified_creation(&self, file: &FileView, creation: &Syn) -> Option<Report> {
        let object = creation
            .children
            .first()
            .filter(|first| first.kind != "new")?;
        let created = creation
            .child("type")
            .filter(|written| written.kind == "type_identifier")?;
        let receiver = self.certain(object, file)?;
        if receiver.dimensions > 0 || !receiver.arguments.is_empty() {
            return None;
        }
        let owner = self.of_type(&receiver, file)?;
        let family = self.with_supertypes(&owner);
        let member = family.iter().find_map(|above| {
            let (_, member) = member_type(above.node, &created.text)?;
            self.declared(above.file, member)
        });
        let Some(member) = member else {
            if !self.hierarchy_known(&owner, &mut Vec::new()) {
                return None;
            }
            let shown = receiver.name.rsplit('.').next()?;
            return Some(error(
                created.start,
                created.end,
                format!("{shown}.{} cannot be resolved to a type", created.text),
            ));
        };
        let path = path_of(&member);
        if !is_static_type(&path) {
            return None;
        }
        let name = member_name(&path)?;
        Some(error(
            object.start,
            object.end,
            format!("Illegal enclosing instance specification for type {name}"),
        ))
    }

    /// A top-level class with no constructor of its own whose superclass
    /// is an inner member class: its default constructor has no instance
    /// of the outer class to give the superclass's.
    fn subclass_without_outer(
        &self,
        file: &FileView,
        class: &Syn,
        ancestors: &[&Syn],
    ) -> Option<Report> {
        if ancestors.len() != 1 || ancestors[0].kind != "program" {
            return None;
        }
        let body = class.child("body")?;
        if body
            .children
            .iter()
            .any(|member| member.kind == "constructor_declaration")
        {
            return None;
        }
        let written = class
            .child("superclass")?
            .children
            .iter()
            .find(|child| child.kind != "extends")?;
        let superclass = self.of_type(&type_of_node(written), file)?;
        let path = path_of(&superclass);
        if !is_inner_member(&path) {
            return None;
        }
        // The outer class: the type declaration the inner one is a member of.
        let outer = path[..path.len() - 1]
            .iter()
            .rposition(|node| is_type_declaration(node))?;
        let outer = member_name(&path[..=outer])?;
        let name = class.child("name")?;
        Some(error(
            name.start,
            name.end,
            format!(
                "No enclosing instance of type {outer} is available due to some intermediate constructor invocation"
            ),
        ))
    }
}

/// `Outer.this` in a static member type of `Outer`: over the whole
/// expression.
fn qualified_this(access: &Syn, ancestors: &[&Syn]) -> Option<Report> {
    if access.child("field")?.kind != "this" {
        return None;
    }
    let qualifier = access
        .child("object")
        .filter(|object| object.kind == "identifier")?;
    let mut static_crossed = false;
    for (index, around) in ancestors.iter().enumerate().rev() {
        if is_type_declaration(around) {
            let path = &ancestors[..=index];
            if around
                .child("name")
                .is_some_and(|name| name.text == qualifier.text)
            {
                if !static_crossed {
                    return None;
                }
                let name = member_name(path)?;
                return Some(error(
                    access.start,
                    access.end,
                    format!("No enclosing instance of the type {name} is accessible in scope"),
                ));
            }
            // A local or anonymous type on the way: named otherwise.
            member_name(path)?;
            static_crossed |= is_static_type(path);
            continue;
        }
        // A static method or initializer, or a local or anonymous class:
        // another rule, or none, speaks for those.
        let in_static_member = matches!(
            around.kind.as_str(),
            "method_declaration" | "field_declaration"
        ) && modifiers_say(around, "static")
            || around.kind == "static_initializer";
        if in_static_member || around.kind == "object_creation_expression" {
            return None;
        }
    }
    None
}
