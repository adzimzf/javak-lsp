//! A Kotlin declaration as a Java file sees it: what the class file has.
//! The Kotlin side reads its own tree into a [`JvmMember`]; the shared rules
//! of the JVM shape are in `interop`.

use crate::feature::semantic::{
    defaulted_parameters,
    Found, Snapshot, facade_class_name, is_type_declaration, path_to,
};
use crate::interop::{
    self, AccessorUse, JvmKind, JvmMember, accessor_method_names, java_hover_signature,
};
use crate::feature::Parameter;
use crate::parser::Syn;

/// The hover signature of `found`, a Kotlin declaration, where a Java file
/// writes it as `written`. `None` for a declaration the class file has no
/// member for.
pub(super) fn signature(
    snapshot: &Snapshot,
    found: &Found<'_>,
    written: &str,
    constructs: bool,
) -> Option<String> {
    // jdtls shows an enum constant by its name alone.
    if found.node.kind == "enum_constant" {
        return Some(found.name.text.clone());
    }
    if constructs && is_type_declaration(found.node) {
        return constructor(snapshot, found).map(|member| java_hover_signature(&member));
    }
    member(snapshot, found, written).map(|member| java_hover_signature(&member))
}

/// The constructor a `new` expression calls on a class: the primary one
/// (a Kotlin class with none has the no-argument one).
fn constructor(snapshot: &Snapshot, found: &Found<'_>) -> Option<JvmMember> {
    let node = found.node;
    if node.kind != "class_declaration" {
        return None;
    }
    let parameters = node
        .first("formal_parameters")
        .map(|parameters| {
            parameters
                .all("formal_parameter")
                .filter_map(|parameter| {
                    Some((
                        java_type(&parameter.child("type")?.text),
                        parameter.child("name")?.text.clone(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    Some(JvmMember {
        kind: JvmKind::Constructor,
        owner: snapshot.qualified_type_name(found.file, node),
        name: found.name.text.clone(),
        returns: String::new(),
        parameters,
        modifiers: Vec::new(),
        constant: None,
    })
}

fn member(snapshot: &Snapshot, found: &Found<'_>, written: &str) -> Option<JvmMember> {
    let node = found.node;
    let name = found.name.text.clone();
    if is_type_declaration(node) {
        let qualified = snapshot.qualified_type_name(found.file, node);
        // `Registry.INSTANCE` of Java is the static field a Kotlin
        // `object` compiles to: the field, not the type, is what hover shows.
        if written == "INSTANCE" && name != written && node.first("object").is_some() {
            return Some(JvmMember {
                kind: JvmKind::Field,
                returns: qualified.clone(),
                owner: qualified,
                name: written.to_owned(),
                parameters: Vec::new(),
                modifiers: Vec::new(),
                constant: None,
            });
        }
        return Some(JvmMember {
            kind: JvmKind::Class,
            owner: qualified,
            name,
            returns: String::new(),
            parameters: Vec::new(),
            modifiers: Vec::new(),
            constant: None,
        });
    }
    let modifiers = modifier_text(node);
    let owner = match snapshot.owner_of(found) {
        Some(owner) => {
            let outer = snapshot.qualified_type_name(owner.file, owner.node);
            match companion_of(found, &owner) {
                // A companion function is a member of the nested `Companion`
                // class, unless `@JvmStatic` makes it static on the outer class.
                Some(companion)
                    if node.kind == "method_declaration" && !modifiers.contains("JvmStatic") =>
                {
                    format!("{outer}.{companion}")
                }
                _ => outer,
            }
        }
        None => qualified_facade(snapshot, found)?,
    };
    match node.kind.as_str() {
        "method_declaration" => Some(JvmMember {
            kind: JvmKind::Method,
            owner,
            name,
            returns: node
                .child("type")
                .map_or_else(|| "void".to_owned(), |written| java_type(&written.text)),
            parameters: snapshot
                .receiver_parameter(found)
                .map(|receiver| (java_type(&receiver.written), receiver.name))
                .into_iter()
                .chain(
                    node.child("parameters")
                        .map(|parameters| {
                            parameters
                                .children
                                .iter()
                                .filter_map(|parameter| {
                                    Some((
                                        java_type(&parameter.child("type")?.text),
                                        parameter.child("name")?.text.clone(),
                                    ))
                                })
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default(),
                )
                .collect(),
            modifiers: Vec::new(),
            constant: None,
        }),
        "field_declaration" | "formal_parameter" => {
            let returns = java_type(&snapshot.type_of_declaration(found)?.written());
            let constant = modifiers.split_whitespace().any(|word| word == "const");
            let mut shown = Vec::new();
            if constant {
                shown.extend(["static", "final"]);
            }
            let is_val = node.first("val").is_some() || node.text.trim_start().starts_with("val ");
            if interop::component_number(written).is_some() {
                return Some(method(owner, written.to_owned(), returns, Vec::new()));
            }
            match interop::accessor_use(&name, written) {
                AccessorUse::Field if !constant && is_val => shown.push("final"),
                AccessorUse::Field => {}
                AccessorUse::Getter => {
                    let (getter, _) = accessor_method_names(&name);
                    return Some(method(owner, getter, returns, Vec::new()));
                }
                AccessorUse::Setter => {
                    let (_, setter) = accessor_method_names(&name);
                    let value = vec![(returns, "value".to_owned())];
                    return Some(method(owner, setter, "void".to_owned(), value));
                }
            }
            Some(JvmMember {
                kind: JvmKind::Field,
                owner,
                name,
                returns,
                parameters: Vec::new(),
                modifiers: shown,
                constant: constant
                    .then(|| node.first("variable_declarator")?.child("value"))
                    .flatten()
                    .map(|value| value.text.clone()),
            })
        }
        _ => None,
    }
}

/// The name of the companion object `found` is declared directly in, when
/// that companion sits inside `owner`.
fn companion_of(found: &Found<'_>, owner: &Found<'_>) -> Option<String> {
    let path = path_to(&found.file.tree, found.name.start);
    let companion = path
        .iter()
        .rev()
        .find(|node| node.kind == "companion_object" || is_type_declaration(node))
        .filter(|node| node.kind == "companion_object" && node.start > owner.node.start)?;
    Some(
        companion
            .child("name")
            .map_or("Companion", |name| name.text.as_str())
            .to_owned(),
    )
}

fn method(
    owner: String,
    name: String,
    returns: String,
    parameters: Vec<(String, String)>,
) -> JvmMember {
    JvmMember {
        kind: JvmKind::Method,
        owner,
        name,
        returns,
        parameters,
        modifiers: Vec::new(),
        constant: None,
    }
}

/// The modifiers written before a declaration, as one text.
fn modifier_text(node: &Syn) -> String {
    node.first("modifiers")
        .map(|modifiers| modifiers.text.clone())
        .unwrap_or_default()
}

/// The facade class of the file a top-level declaration is in, qualified.
fn qualified_facade(snapshot: &Snapshot, found: &Found<'_>) -> Option<String> {
    let facade = facade_class_name(found.file)?;
    Some(match snapshot.package(found.file) {
        Some(package) if !package.is_empty() => format!("{package}.{facade}"),
        _ => facade,
    })
}

/// The signatures `@JvmOverloads` makes of a Kotlin function, each as the
/// indexes of the parameters it keeps, the longest first: the class file
/// has the function whole, then one more for each parameter with a default
/// value, dropping those from the last one. Empty without the annotation or
/// without a default value.
pub(super) fn jvm_overloads(declaration: &Syn) -> Vec<Vec<usize>> {
    let annotated = declaration.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .all("annotation")
            .any(|annotation| annotation.text.trim_start_matches('@') == "JvmOverloads")
    });
    if !annotated || declaration.kind != "method_declaration" {
        return Vec::new();
    }
    let defaulted = defaulted_parameters(declaration);
    let mut kept: Vec<usize> = (0..defaulted.len()).collect();
    let mut variants = vec![kept.clone()];
    for at in (0..defaulted.len()).rev().filter(|at| defaulted[*at]) {
        kept.retain(|kept_at| *kept_at != at);
        variants.push(kept.clone());
    }
    if variants.len() == 1 { Vec::new() } else { variants }
}

/// A Kotlin parameter as a Java signature writes it: `int times`,
/// `int... values`.
pub(super) fn parameter(parameter: &Parameter) -> String {
    let spread = if parameter.spread { "..." } else { "" };
    format!("{}{spread} {}", java_type(&parameter.written), parameter.name)
}

/// The return type of a Kotlin function as Java writes it: no type is `void`.
pub(super) fn returns(written: Option<&str>) -> String {
    java_type(written.unwrap_or("Unit"))
}

/// A Kotlin type as Java writes it; `Unit` is `void`, a type Java writes
/// differently stays as written.
fn java_type(written: &str) -> String {
    if written.trim() == "Unit" {
        return "void".to_owned();
    }
    let java = crate::feature::semantic::java_type_of_kotlin(written);
    if java.is_empty() {
        written.trim().trim_end_matches('?').to_owned()
    } else {
        java
    }
}
