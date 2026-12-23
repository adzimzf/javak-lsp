//! What hover shows of a Java constructor a Kotlin file calls, as the Kotlin
//! LSP writes it: the class it is from, the Java header with one parameter to
//! a line, then the class and its constructor as Kotlin sees them.

use crate::feature::semantic::{Found, Snapshot};

use super::java_hover::{class_kotlin, collapsed, kotlin_type, modifier_words, owner_origin};

/// The Java header, the Kotlin declaration and the origin line of the
/// constructor `found`.
pub(super) fn parts(snapshot: &Snapshot, found: &Found) -> Option<(String, String, String)> {
    let owner = snapshot.owner_of(found)?;
    let parameters: Vec<_> = found
        .node
        .child("parameters")?
        .children
        .iter()
        .filter(|parameter| parameter.kind == "formal_parameter")
        .collect();
    let written: Vec<String> = parameters
        .iter()
        .map(|parameter| collapsed(&parameter.text))
        .collect();
    let list = if written.is_empty() {
        "()".to_owned()
    } else {
        format!("(\n    {}\n)", written.join(",\n    "))
    };
    let mut words = modifier_words(found.node);
    words.push(format!("{}{list}", found.name.text));
    let mut header = words.join(" ");
    // IntelliJ infers that a constructor with an empty body is pure.
    let empty = found.node.child("body").is_some_and(|body| {
        body.children
            .iter()
            .all(|child| !child.kind.ends_with("statement"))
    });
    if empty {
        header.insert_str(0, "@Contract(pure = true) \n");
    }
    let kotlin_parameters: Vec<String> = parameters
        .iter()
        .filter_map(|parameter| {
            Some(format!(
                "{}: {}",
                parameter.child("name")?.text,
                kotlin_type(&parameter.child("type")?.text)
            ))
        })
        .collect();
    let kotlin = format!(
        "{}\nconstructor({})",
        class_kotlin(owner.node)?,
        kotlin_parameters.join(", ")
    );
    Some((header, kotlin, owner_origin(snapshot, &owner)?))
}
