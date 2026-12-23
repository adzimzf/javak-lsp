//! What Java sees of the members of a Kotlin type, for the members a Java
//! file completes: a property is its accessors or a field, what an `object`
//! or a companion holds is static where Kotlin says so. The rules are in
//! [`crate::interop`]; this reads the lowered tree for what they ask.

use crate::interop::{self, PropertyOnJvm};
use crate::parser::Syn;

/// A member as Java sees it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum View {
    /// Java cannot name it.
    Hidden,
    /// A method, or any member that is the same on both sides.
    Plain { is_static: bool },
    /// A property compiled to a field.
    Field { is_static: bool },
    /// A property compiled to a getter, and a setter when `mutable`.
    Accessors { is_static: bool, mutable: bool },
}

impl View {
    /// The same member, static.
    pub(super) fn made_static(self) -> Self {
        match self {
            Self::Hidden => Self::Hidden,
            Self::Plain { .. } => Self::Plain { is_static: true },
            Self::Field { .. } => Self::Field { is_static: true },
            Self::Accessors { mutable, .. } => Self::Accessors {
                is_static: true,
                mutable,
            },
        }
    }

    pub(super) fn is_static(self) -> bool {
        matches!(
            self,
            Self::Plain { is_static: true }
                | Self::Field { is_static: true }
                | Self::Accessors {
                    is_static: true,
                    ..
                }
        )
    }
}

/// Whether the type declaration is a Kotlin `object` (a companion is one).
pub(super) fn is_object(declaration: &Syn) -> bool {
    declaration.kind == "companion_object" || declaration.first("object").is_some()
}

/// The companion objects a Kotlin class declares.
pub(super) fn companions(declaration: &Syn) -> Vec<&Syn> {
    declaration
        .child("body")
        .into_iter()
        .flat_map(|body| &body.children)
        .filter(|child| child.kind == "companion_object")
        .collect()
}

fn says(member: &Syn, word: &str) -> bool {
    member
        .first("modifiers")
        .is_some_and(|modifiers| modifiers.text.split_whitespace().any(|found| found == word))
}

fn is_mutable(member: &Syn) -> bool {
    member.text.trim_start().starts_with("var ")
        || member
            .children
            .iter()
            .any(|child| child.kind == "var" || (child.kind == "modifiers" && child.text == "var"))
}

/// How Java sees `member` of a Kotlin type: in an `object` (`singleton`),
/// or in the companion of a class (`in_companion`).
pub(super) fn view(member: &Syn, singleton: bool, in_companion: bool) -> View {
    let jvm_static = says(member, "@JvmStatic");
    if crate::feature::semantic::is_kotlin_property(member) {
        return match interop::kotlin_property_on_jvm(
            says(member, "const"),
            says(member, "@JvmField"),
            says(member, "lateinit"),
            jvm_static,
            singleton,
            in_companion,
        ) {
            PropertyOnJvm::Hidden => View::Hidden,
            PropertyOnJvm::Field { is_static } => View::Field { is_static },
            PropertyOnJvm::Accessors { is_static } => View::Accessors {
                is_static,
                mutable: is_mutable(member),
            },
        };
    }
    match member.kind.as_str() {
        "method_declaration" if in_companion && !jvm_static => View::Hidden,
        "method_declaration" => View::Plain {
            is_static: jvm_static,
        },
        _ if in_companion => View::Hidden,
        _ => View::Plain { is_static: false },
    }
}

/// The `N` of the `componentN()` function the compiler makes for `member`:
/// the place of a property in the primary constructor of a `data class`.
pub(super) fn data_component(declaration: &Syn, member: &Syn) -> Option<usize> {
    let data = declaration
        .first("modifiers")
        .is_some_and(|modifiers| modifiers.text.split_whitespace().any(|found| found == "data"));
    if !data || says(member, "private") {
        return None;
    }
    declaration
        .child("parameters")?
        .children
        .iter()
        .filter(|child| {
            child.kind == "formal_parameter" && crate::feature::semantic::is_kotlin_property(child)
        })
        .position(|child| std::ptr::eq(child, member))
        .map(|at| at + 1)
}

/// The functions and properties a Kotlin file declares at its top level, with
/// their names.
pub(super) fn top_level_members(tree: &Syn) -> Vec<(&Syn, &Syn)> {
    let mut members = Vec::new();
    for child in &tree.children {
        match child.kind.as_str() {
            "method_declaration" => members.extend(child.child("name").map(|name| (child, name))),
            "field_declaration" if child.child("receiver").is_none() => {
                members.extend(
                    child
                        .all("variable_declarator")
                        .filter_map(|declarator| declarator.child("name"))
                        .map(|name| (child, name)),
                );
            }
            _ => {}
        }
    }
    members
}
