//! A type alias in a completion item, as the Kotlin LSP writes it: a
//! parameter of one is followed by what it stands for
//! (`comparator: Comparator<in T> /* = Comparator<in T> */`), and an alias
//! of a Java functional interface is offered as a lambda too
//! (`{ comparator: (String!, String!) -> Int }`).

use super::hover::{is_type_node, type_text};
use super::inference::{Written, split_type, substitute, without_variance};
use super::java_hover;
use crate::feature::semantic::{FileView, Snapshot, TypeAlias, members_of, type_parameter_names};
use crate::parser::Syn;

/// What `written` (`Comparator<in R>`) stands for where it names a type
/// alias the file at `from` sees, its types qualified as the alias writes
/// them (`java.util.Comparator<in R>`).
fn expansion(snapshot: &Snapshot, from: &FileView, written: &str) -> Option<String> {
    if written.ends_with('?') {
        return None;
    }
    let (base, arguments) = split_type(written);
    if base.contains('.') {
        return None;
    }
    let TypeAlias { parameters, target } = snapshot.type_alias(base, from)?;
    let standing: Written = parameters
        .into_iter()
        .zip(arguments.iter().map(|argument| (*argument).to_owned()))
        .collect();
    Some(substitute(&target, &standing))
}

/// `text` with every package qualifier taken off its types
/// (`java.util.Comparator<in R>` → `Comparator<in R>`).
fn unqualified(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut word = String::new();
    let flush = |word: &mut String, result: &mut String| {
        result.push_str(word.rsplit('.').next().unwrap_or(word));
        word.clear();
    };
    for character in text.chars() {
        if character.is_alphanumeric() || character == '_' || character == '.' {
            word.push(character);
        } else {
            flush(&mut word, &mut result);
            result.push(character);
        }
    }
    flush(&mut word, &mut result);
    result
}

/// `listed` (the parameter list as written, `(comparator: Comparator<in T>)`)
/// with each parameter of `parameters` whose type is an alias followed by
/// what it stands for.
pub(super) fn with_expansions(
    snapshot: &Snapshot,
    from: &FileView,
    parameters: &Syn,
    listed: String,
) -> String {
    let mut listed = listed;
    for parameter in parameters.all("parameter") {
        let Some(name) = parameter.first("identifier") else {
            continue;
        };
        let Some(written) = parameter.children.iter().find(|child| is_type_node(child)) else {
            continue;
        };
        let written = type_text(written);
        let Some(expanded) = expansion(snapshot, from, &written) else {
            continue;
        };
        let declared = format!("{}: {written}", name.text);
        if let Some(at) = listed.find(&declared) {
            let end = at + declared.len();
            listed.insert_str(end, &format!(" /* = {} */", unqualified(&expanded)));
        }
    }
    listed
}

/// The function type a lambda passed for `written` has, where `written`
/// (`Comparator<in String>`) is an alias of a Java interface with one
/// abstract method: that method's parameters and result in Kotlin's
/// platform types (`(String!, String!) -> Int`).
pub(super) fn sam_function_type(snapshot: &Snapshot, from: &FileView, written: &str) -> Option<String> {
    let expanded = expansion(snapshot, from, written)?;
    function_type_of(snapshot, from, &expanded)
}

/// The function type a lambda passed for `written`, a Java interface with
/// one abstract method (`Consumer<in String>`), has.
pub(super) fn function_type_of(snapshot: &Snapshot, from: &FileView, written: &str) -> Option<String> {
    let (base, arguments) = split_type(written);
    let interface = snapshot.type_named(base, from)?;
    if interface.file.language == from.language {
        return None;
    }
    let mut abstract_methods = members_of(interface.node).into_iter().filter(|(member, name)| {
        member.kind == "method_declaration"
            && member.child("body").is_none()
            && !matches!(name.text.as_str(), "equals" | "hashCode" | "toString")
            && !member.children.iter().any(|child| {
                child.kind == "modifiers"
                    && child
                        .text
                        .split_whitespace()
                        .any(|word| word == "default" || word == "static")
            })
    });
    let (method, _) = abstract_methods.next()?;
    if abstract_methods.next().is_some() {
        return None;
    }
    let (_, parameters, returns, _) = java_hover::kotlin_view(method, false)?;
    let standing: Written = type_parameter_names(interface.node)
        .into_iter()
        .zip(arguments.iter().map(|argument| without_variance(argument).to_owned()))
        .collect();
    let listed = format!("_<{}>", parameters.trim_start_matches('(').trim_end_matches(')'));
    let (_, listed) = split_type(&listed);
    let types: Vec<String> = listed
        .into_iter()
        .filter(|parameter| !parameter.is_empty())
        .map(|parameter| parameter.split_once(": ").map_or(parameter, |(_, type_)| type_).to_owned())
        .collect();
    Some(substitute(
        &format!("({}) -> {returns}", types.join(", ")),
        &standing,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_qualified_type_is_written_by_its_simple_name() {
        assert_eq!(unqualified("java.util.Comparator<in R>"), "Comparator<in R>");
        assert_eq!(unqualified("Map<kotlin.String, T>"), "Map<String, T>");
    }
}
