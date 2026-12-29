//! What hover shows of a Java constructor a Kotlin file calls, as the Kotlin
//! LSP writes it: the class it is from, the Java header with one parameter to
//! a line, then the class and its constructor as Kotlin sees them.

use crate::feature::semantic::{Found, Snapshot};

use super::java_hover::{class_kotlin, collapsed, kotlin_type, modifier_words, owner_origin, qualified_name};
use super::jdk_annotations;

/// The Java header, the Kotlin declaration and the origin line of the
/// constructor `found`. A JDK constructor takes its external annotations
/// (`@Contract`, `@NotNull` on a parameter) as a method does.
pub(super) fn parts(snapshot: &Snapshot, found: &Found) -> Option<(String, String, String)> {
    let owner = snapshot.owner_of(found)?;
    let parameters: Vec<_> = found
        .node
        .child("parameters")?
        .children
        .iter()
        .filter(|parameter| parameter.kind == "formal_parameter")
        .collect();
    let declared: Vec<String> = parameters
        .iter()
        .filter_map(|parameter| Some(parameter.child("type")?.text.clone()))
        .collect();
    let annotations = qualified_name(snapshot, &owner)
        .and_then(|class| jdk_annotations::of_method(&class, &found.name.text, &declared))
        .unwrap_or_default();
    let mut declaration = annotations.declaration;
    // IntelliJ infers that a constructor is pure when its body is empty or
    // only assigns fields a new object, a name or a literal. The file's own
    // `@Contract` wins over that guess.
    if !declaration.iter().any(|written| written.starts_with("@Contract"))
        && super::java_purity::constructor_is_pure(found.node)
    {
        declaration.push("@Contract(pure = true)".into());
    }
    let written: Vec<(String, Option<&'static str>)> = parameters
        .iter()
        .enumerate()
        .map(|(index, parameter)| {
            (collapsed(&parameter.text), annotations.parameters.get(index).copied().flatten())
        })
        .collect();
    let header = header(modifier_words(found.node), &found.name.text, &written, &declaration);
    let kotlin_parameters: Vec<String> = parameters
        .iter()
        .enumerate()
        .filter_map(|(index, parameter)| {
            let mut shown = kotlin_type(&parameter.child("type")?.text);
            if annotations.parameters.get(index).copied().flatten().is_some() {
                shown = shown.trim_end_matches('!').to_owned();
            }
            Some(format!("{}: {shown}", parameter.child("name")?.text))
        })
        .collect();
    let kotlin = format!(
        "{}\nconstructor({})",
        class_kotlin(owner.node)?,
        kotlin_parameters.join(", ")
    );
    Some((header, kotlin, owner_origin(snapshot, &owner)?))
}

/// The Java header of a constructor: the `declaration` lines above it, then
/// the modifiers, the name and the parameters one to a line, each with the
/// nullness the external annotations give it (`@NotNull String child`).
pub(super) fn header(
    mut words: Vec<String>,
    name: &str,
    parameters: &[(String, Option<&'static str>)],
    declaration: &[String],
) -> String {
    let list = if parameters.is_empty() {
        "()".to_owned()
    } else {
        let lines: Vec<String> = parameters
            .iter()
            .map(|(written, nullness)| match nullness {
                Some(nullness) => format!("{nullness} {written}"),
                None => written.clone(),
            })
            .collect();
        format!("(\n    {}\n)", lines.join(",\n    "))
    };
    words.push(format!("{name}{list}"));
    let mut header = words.join(" ");
    for written in declaration.iter().rev() {
        header.insert_str(0, &format!("{written} \n"));
    }
    header
}
