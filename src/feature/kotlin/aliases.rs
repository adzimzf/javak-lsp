//! A type alias in a completion item, as the Kotlin LSP writes it: a
//! parameter of one is followed by what it stands for
//! (`comparator: Comparator<in T> /* = Comparator<in T> */`), and an alias
//! of a Java functional interface is offered as a lambda too
//! (`{ comparator: (String!, String!) -> Int }`).

use super::hover::{is_type_node, type_text};
use super::inference::{Written, split_type, substitute, without_variance};
use super::java_hover;
use crate::feature::semantic::{FileView, Found, Snapshot, TypeAlias, members_of, path_to, type_parameter_names};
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

/// `written` (a result type) followed by what it stands for where it names
/// a type alias (`HashSet<Char> /* = HashSet<Char> */`). What it stands for
/// has the aliases among its own arguments expanded the same way
/// (`Validated<Nel<E>> /* = NonEmptyList<E> */`).
pub(super) fn with_expansion(snapshot: &Snapshot, from: &FileView, written: &str) -> String {
    match fully_expanded(snapshot, from, written) {
        Some(expanded) => format!("{written} /* = {} */", expanded_arguments(snapshot, from, &expanded)),
        None => written.to_owned(),
    }
}

/// What `written` stands for, unqualified, once every alias on the way is
/// followed.
fn fully_expanded(snapshot: &Snapshot, from: &FileView, written: &str) -> Option<String> {
    let mut current = unqualified(&expansion(snapshot, from, written)?);
    for _ in 0..8 {
        match expansion(snapshot, from, &current) {
            Some(next) => current = unqualified(&next),
            None => break,
        }
    }
    Some(current)
}

/// `written` with each of its type arguments that names an alias followed by
/// what it stands for.
fn expanded_arguments(snapshot: &Snapshot, from: &FileView, written: &str) -> String {
    let nullable = written.ends_with('?');
    let (base, arguments) = split_type(written);
    if arguments.is_empty() || base.contains(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')) {
        return written.to_owned();
    }
    let listed: Vec<String> = arguments
        .into_iter()
        .map(|argument| {
            let variance = argument
                .strip_prefix("in ")
                .map(|_| "in ")
                .or_else(|| argument.strip_prefix("out ").map(|_| "out "))
                .unwrap_or("");
            let bare = without_variance(argument);
            format!("{variance}{}", annotated(snapshot, from, bare))
        })
        .collect();
    format!("{base}<{}>{}", listed.join(", "), if nullable { "?" } else { "" })
}

/// A type argument as it is written inside an expansion: followed by what
/// it stands for where it is an alias, its own arguments likewise.
fn annotated(snapshot: &Snapshot, from: &FileView, written: &str) -> String {
    match fully_expanded(snapshot, from, written) {
        Some(expanded) => format!("{written} /* = {} */", expanded_arguments(snapshot, from, &expanded)),
        None => expanded_arguments(snapshot, from, written),
    }
}

/// `description` without the expansions that follow its type.
pub(super) fn without_expansion(description: &str) -> &str {
    description.split(" /* = ").next().unwrap_or(description)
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
        // A qualified type (`java.util.Comparator<in T>`) names that class,
        // not the alias of the same simple name (`kotlin.Comparator`).
        if written_qualified(&written.text) {
            continue;
        }
        let written = type_text(written);
        let declared = format!("{}: {written}", name.text);
        let Some(at) = listed.find(&declared) else {
            continue;
        };
        if let Some(expanded) = expansion(snapshot, from, &written) {
            let end = at + declared.len();
            listed.insert_str(end, &format!(" /* = {} */", unqualified(&expanded)));
        } else if let Some((receiver, rest)) = split_receiver(&written)
            && let Some(expanded) = expansion(snapshot, from, receiver)
        {
            // The receiver of a function type: `Builder.(String) -> Unit`.
            let end = at + declared.len() - written.len() + receiver.len();
            debug_assert!(rest.starts_with(".("));
            listed.insert_str(end, &format!(" /* = {} */", unqualified(&expanded)));
        }
    }
    listed
}

/// Whether the type `text` is written with a package (`java.util.List<T>`).
fn written_qualified(text: &str) -> bool {
    let (base, _) = split_type(text);
    let base = base.trim_start();
    base.contains('.') && !base.contains(['(', ' '])
}

/// A function type with a receiver (`Builder<T>.(String) -> Unit`) split
/// into its receiver (`Builder<T>`) and the rest (`.(String) -> Unit`).
fn split_receiver(written: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (at, character) in written.char_indices() {
        match character {
            '<' | '(' if depth > 0 || character == '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            ')' => depth = depth.saturating_sub(1),
            '.' if depth == 0 && written[at + 1..].starts_with('(') => {
                return (at > 0).then(|| written.split_at(at));
            }
            '(' | ' ' | '?' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// The function type a lambda passed for `written` has, where `written`
/// (`Comparator<in String>`) is an alias of a Java interface with one
/// abstract method: that method's parameters and result in Kotlin's
/// platform types (`(String!, String!) -> Int`).
pub(super) fn sam_function_type(snapshot: &Snapshot, found: &Found<'_>, written: &str) -> Option<String> {
    let from = found.file;
    // Kotlin spec, "Declaration scopes": a type parameter hides a classifier
    // of its name, so it names no interface. A search for it would read
    // every file.
    let base = written.trim_end_matches('?');
    if path_to(&from.tree, found.node.start)
        .into_iter()
        .any(|scope| type_parameter_names(scope).iter().any(|name| name == base))
    {
        return None;
    }
    // An alias (`Comparator`) stands for the Java interface; a Java
    // interface written itself (`java.util.Comparator<in T>`, or imported
    // from Java) is the interface.
    match expansion(snapshot, from, written) {
        Some(expanded) => function_type_of(snapshot, from, &expanded),
        None => function_type_of(snapshot, from, written),
    }
}

/// The abstract methods of a Java interface and of the interfaces above it.
fn abstract_methods_of<'a>(snapshot: &'a Snapshot, interface: &Found<'a>) -> Vec<&'a Syn> {
    let mut found: Vec<&Syn> = members_of(interface.node)
        .into_iter()
        .filter(|(member, name)| {
            member.kind == "method_declaration"
                && member.child("body").is_none()
                && !matches!(name.text.as_str(), "equals" | "hashCode" | "toString")
                && !member.children.iter().any(|child| {
                    child.kind == "modifiers"
                        && child.text.split_whitespace().any(|word| word == "default" || word == "static")
                })
        })
        .map(|(member, _)| member)
        .collect();
    for above in snapshot.supertypes(interface) {
        found.extend(abstract_methods_of(snapshot, &above));
    }
    found
}

/// The function type a lambda passed for `written`, a Java interface with
/// one abstract method (`Consumer<in String>`), has.
pub(super) fn function_type_of(snapshot: &Snapshot, from: &FileView, written: &str) -> Option<String> {
    let (base, arguments) = split_type(written);
    let interface = snapshot.type_named(base, from)?;
    // Only an interface is converted from a lambda: a class that implements
    // one (`File` is a `Comparable`) is not.
    if interface.file.language == from.language || interface.node.kind != "interface_declaration" {
        return None;
    }
    let mut abstract_methods = abstract_methods_of(snapshot, &interface).into_iter();
    let method = abstract_methods.next()?;
    if abstract_methods.next().is_some() {
        return None;
    }
    let (_, parameters, returns, _) = java_hover::kotlin_view(method, false)?;
    let standing: Written = type_parameter_names(interface.node)
        .into_iter()
        .zip(arguments.iter().map(|argument| without_variance(argument).trim_end_matches('!').to_owned()))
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
    use tower_lsp::lsp_types::Url;

    use super::*;
    use crate::indexer::Indexer;
    use crate::language::Language;

    #[test]
    fn a_type_written_with_its_package_names_the_class_not_an_alias() {
        assert!(written_qualified("java.util.Comparator<in T>"));
        assert!(!written_qualified("Comparator<in T>"));
        assert!(!written_qualified("Builder.(String) -> Unit"));
    }

    #[test]
    fn a_qualified_type_is_written_by_its_simple_name() {
        assert_eq!(unqualified("java.util.Comparator<in R>"), "Comparator<in R>");
        assert_eq!(unqualified("Map<kotlin.String, T>"), "Map<String, T>");
    }

    #[test]
    fn the_receiver_of_a_function_type_is_split_off() {
        assert_eq!(
            split_receiver("Builder.(String) -> Unit"),
            Some(("Builder", ".(String) -> Unit"))
        );
        assert_eq!(
            split_receiver("Builder<in T>.(Map<String, T>) -> Unit"),
            Some(("Builder<in T>", ".(Map<String, T>) -> Unit"))
        );
        assert_eq!(split_receiver("(String) -> Unit"), None);
        assert_eq!(split_receiver("StringBuilder"), None);
        assert_eq!(split_receiver("kotlin.collections.List<String>"), None);
    }

    #[test]
    fn a_type_parameter_is_no_functional_interface_but_a_class_of_its_name_is() {
        let java = "package demo;\ninterface Task {\n    void run(String text);\n}\n";
        let source = "package demo\nfun <Task> first(value: Task) {}\nfun second(value: Task) {}\n";
        let indexer = Indexer::new();
        let java_uri = Url::parse("file:///work/Task.java").unwrap();
        indexer.open(java_uri, java.to_owned(), Language::Java);
        let uri = Url::parse("file:///work/Main.kt").unwrap();
        indexer.open(uri.clone(), source.to_owned(), Language::Kotlin);
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri).unwrap();
        let function = |name: &str| {
            file.tree
                .walk()
                .into_iter()
                .find(|node| {
                    node.kind == "method_declaration"
                        && node.child("name").is_some_and(|id| id.text == name)
                })
                .unwrap()
        };
        let found = |name: &str| Found {
            file,
            node: function(name),
            name: function(name).child("name").unwrap(),
            bindings: Default::default(),
        };
        assert_eq!(sam_function_type(&snapshot, &found("first"), "Task"), None);
        assert!(sam_function_type(&snapshot, &found("second"), "Task").is_some());
    }
}
