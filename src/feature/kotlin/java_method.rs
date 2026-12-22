//! What hover shows of a method of a JDK class, for a Kotlin file: the Java
//! header with what IntelliJ's external annotations say of it, then the
//! method as Kotlin sees it.

use crate::feature::semantic::Found;

use super::java_hover::{collapsed, kotlin_type, method_header_in, method_kotlin, qualified_name, returns_a_field};

/// The header and the Kotlin signature of a JDK method, with what IntelliJ's
/// external annotations say of it: `@NonNls` and the like on lines above,
/// `@NotNull`/`@Nullable` before the return type, which also makes the
/// Kotlin return type `String` or `String?` where it is `String!`. A method
/// that only returns a field is `@Contract(pure = true)`, which IntelliJ
/// infers from its body. Parameters stand one to a line, each with its own
/// `@NotNull`/`@Nullable`.
pub(super) fn annotated(
    snapshot: &crate::feature::semantic::Snapshot,
    found: &Found,
    owner: &Found,
) -> Option<(String, String)> {
    let mut header = method_header_in(found.node, &|text| collapsed(text), true, true)?;
    let mut kotlin = method_kotlin(found.node, owner)?;
    let parameters: Vec<(String, String)> = found
        .node
        .child("parameters")?
        .children
        .iter()
        .filter(|parameter| parameter.kind == "formal_parameter")
        .filter_map(|parameter| {
            Some((parameter.child("name")?.text.clone(), parameter.child("type")?.text.clone()))
        })
        .collect();
    let types: Vec<String> = parameters.iter().map(|(_, declared)| declared.clone()).collect();
    let mut annotations = qualified_name(snapshot, owner)
        .and_then(|class| super::jdk_annotations::of_method(&class, &found.name.text, &types))
        .unwrap_or_default();
    if !annotations
        .declaration
        .iter()
        .any(|written| written.starts_with("@Contract"))
        && returns_a_field(found.node, owner.node)
    {
        annotations.declaration.push("@Contract(pure = true)".into());
    }
    if let Some(nullness) = annotations.nullness {
        let returned = collapsed(&found.node.child("type")?.text);
        let at = header.find(&format!("{returned} {}(", found.name.text))?;
        header.insert_str(at, &format!("{nullness} "));
        if kotlin.contains("): ") && kotlin.ends_with('!') {
            kotlin.pop();
            if nullness == "@Nullable" {
                kotlin.push('?');
            }
        }
    }
    let removes_element = removes_element(snapshot, found, parameters.len());
    for (index, (name, declared)) in parameters.iter().enumerate() {
        let nullness = annotations.parameters.get(index).copied().flatten();
        if let Some(nullness) = nullness {
            let written = format!("    {} {name}", collapsed(declared));
            header = header.replacen(&written, &format!("    {nullness} {}", written.trim_start()), 1);
        }
        let platform = kotlin_type(declared);
        let mut shown = mutable_collection(&platform);
        if removes_element && declared == "Object" {
            shown = "E".to_owned();
        }
        if nullness.is_some() {
            shown = shown.trim_end_matches('!').to_owned();
        }
        kotlin = kotlin.replacen(&format!("{name}: {platform}"), &format!("{name}: {shown}"), 1);
    }
    for written in annotations.declaration.iter().rev() {
        header.insert_str(0, &format!("{written} \n"));
    }
    Some((header, kotlin))
}

/// A Java collection type as Kotlin writes it where it can be either the
/// read-only or the mutable one: `List<*>!` is `(Mutable)List<*>!`.
fn mutable_collection(platform: &str) -> String {
    let name = platform.split('<').next().unwrap_or(platform).trim_end_matches('!');
    if matches!(name, "List" | "Set" | "Collection" | "Map" | "Iterable" | "ListIterator") {
        format!("(Mutable){platform}")
    } else {
        platform.to_owned()
    }
}

/// Whether the method is `remove(Object)` of a collection: Kotlin maps it
/// to `remove(element: E)`, so its parameter is `E`, not `Any!`.
fn removes_element(snapshot: &crate::feature::semantic::Snapshot, found: &Found, count: usize) -> bool {
    count == 1
        && found.name.text == "remove"
        && snapshot
            .specified_by(found)
            .and_then(|specified| snapshot.owner_of(&specified))
            .is_some_and(|owner| {
                matches!(
                    owner.name.text.as_str(),
                    "Collection" | "List" | "Set" | "Queue" | "Deque" | "SequencedCollection"
                )
            })
}
