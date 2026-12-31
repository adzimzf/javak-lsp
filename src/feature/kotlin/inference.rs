//! What the type parameters of an extension stand for at a call site, as
//! the Kotlin LSP writes them in a completion item: those the receiver fixes,
//! and those its bounds then fix (`C : MutableCollection<in T>` of
//! `filterTo` is `MutableCollection<in String>` on a `Collection<String>`).

use std::collections::HashMap;

use super::extension_bounds::receiver_text;
use super::hover::{Declaration, is_type_node, type_text};
use crate::feature::semantic::{Bindings, Found, Type, type_parameter_names};
use crate::interop;
use crate::language::Language;

/// Whether `class` is a Java collection class that Kotlin reads as a read-only
/// one (`java.lang.Iterable`), its package read from the file.
fn kotlin_read_only(class: &Found<'_>) -> bool {
    if class.file.language != Language::Java {
        return false;
    }
    let package = class.file.tree.first("package_declaration").and_then(|declaration| {
        declaration
            .children
            .iter()
            .find(|part| part.kind != "package")
            .map(|name| name.text.clone())
    });
    interop::is_read_only_java_collection(&package.unwrap_or_default(), &class.name.text)
}

/// The text written for each type parameter that stands for something.
pub(super) type Written = HashMap<String, String>;

/// `bindings` as text.
pub(super) fn written(bindings: &Bindings) -> Written {
    bindings
        .iter()
        .map(|(name, bound)| (name.clone(), kotlin_written(bound)))
        .collect()
}

/// `bindings` as text for the members of `class`. A star projection of a
/// parameter that `class` declares `out` reads as that parameter's upper
/// bound, as the Kotlin LSP writes it (`Iterable<*>` lists `Any?` members).
pub(super) fn member_written(class: &Found<'_>, bindings: &Bindings) -> Written {
    let mut text = written(bindings);
    for (index, name) in type_parameter_names(class.node).iter().enumerate() {
        if text.get(name).is_some_and(|star| star == "*")
            && let Some(bound) = covariant_upper_bound(class, index)
        {
            text.insert(name.clone(), bound);
        }
    }
    text
}

/// The upper bound of the type parameter at `index` of `class` when `class`
/// declares it `out` (`Iterable<out T>`), or is a Java read-only collection
/// that Kotlin declares so: its bound, or `Any?` without one. `None` for a
/// parameter that is invariant or `in`.
fn covariant_upper_bound(class: &Found<'_>, index: usize) -> Option<String> {
    let parameter = class.node.first("type_parameters")?.all("type_parameter").nth(index)?;
    if !parameter.text.trim_start().starts_with("out ") && !kotlin_read_only(class) {
        return None;
    }
    let bound = parameter
        .first("type_bound")
        .and_then(|bound| bound.children.iter().find(|child| is_type_node(child)))
        .map(type_text);
    Some(bound.unwrap_or_else(|| "Any?".to_owned()))
}

/// A type as Kotlin writes it: a star projection is `*`, not Java's `?`,
/// and a nullable type ends in `?` after its arguments (`Group<*>?`).
pub(super) fn kotlin_written(written: &Type) -> String {
    kotlin_text(written).replace("? extends ", "out ")
}

fn kotlin_text(written: &Type) -> String {
    let name = if written.name == "?" && written.wildcard.is_none() {
        "*"
    } else {
        written.name.as_str()
    };
    let arguments = if written.arguments.is_empty() {
        String::new()
    } else {
        let inner: Vec<String> = written.arguments.iter().map(kotlin_text).collect();
        format!("<{}>", inner.join(", "))
    };
    let question = if written.nullable && written.dimensions == 0 { "?" } else { "" };
    // A nested class is written through the class that holds it
    // (`Either.Left<A>`); a package is not written. A qualifier that starts
    // with a package (`com.demo.api.Assertion` of `Assertion.Builder`, as
    // the type was anchored in its file) keeps only the classes after it.
    let qualifier = written
        .qualifier
        .as_deref()
        .map(|qualifier| {
            qualifier
                .split('.')
                .skip_while(|part| !part.starts_with(char::is_uppercase))
                .collect::<Vec<_>>()
                .join(".")
        })
        .filter(|qualifier| !qualifier.is_empty())
        .map(|qualifier| format!("{qualifier}."))
        .unwrap_or_default();
    // `?` binds to the last type of a function type, so a nullable one is
    // written in parentheses: `((String) -> T)?`.
    let name = if !question.is_empty() && name.contains("->") {
        format!("({name})")
    } else {
        name.to_owned()
    };
    let text = format!(
        "{}{qualifier}{name}{arguments}{question}{}",
        written.wildcard.unwrap_or_default(),
        "[]".repeat(written.dimensions)
    );
    match &written.also {
        Some(also) => format!("{text} & {}", kotlin_text(&Type { nullable: written.nullable, ..(**also).clone() })),
        None => text,
    }
}

/// `text` with each type parameter `written` names written as what it
/// stands for, and with no annotation on a type (`@UnsafeVariance E`,
/// `List<@kotlin.internal.NoInfer R>`): the Kotlin LSP writes neither.
pub(super) fn substitute(text: &str, written: &Written) -> String {
    let text = without_annotations(text);
    // A whole type that is a star-projected parameter is the type captured
    // for it, not the projection (`val subject: S` of `Node<*>`).
    let whole = text.trim();
    let (name, nullable) = whole
        .strip_suffix('?')
        .map_or((whole, ""), |name| (name, "?"));
    if written.get(name).is_some_and(|bound| bound == "*") {
        return format!("Captured(*){nullable}");
    }
    let mut result = String::new();
    let mut word = String::new();
    let flush = |word: &mut String, result: &mut String, receiver: bool, question: bool| {
        match written.get(word.as_str()) {
            // A member read through an `out` projection (`Array<out E>`)
            // has the type captured for it, as the Kotlin LSP writes it.
            Some(bound) if bound.starts_with("out ") => {
                result.push_str(&format!("Captured({bound})"));
            }
            // The receiver of a function type (`T.() -> R`) that is a
            // function type itself is written in parentheses.
            // `?` binds to the last type of a function type, so a function
            // type made nullable by `T?` is written `((A) -> B)?`.
            Some(bound) if receiver && is_function_type_text(bound) && !(bound.ends_with('?') && question) => {
                result.push_str(&format!("({bound})"));
            }
            Some(bound) => result.push_str(bound),
            None => result.push_str(word),
        }
        word.clear();
    };
    let characters: Vec<char> = text.chars().collect();
    for (at, &character) in characters.iter().enumerate() {
        if character.is_alphanumeric() || character == '_' {
            word.push(character);
        } else {
            let question = character == '?';
            let receiver = (character == '.' && characters.get(at + 1) == Some(&'(')) || question;
            flush(&mut word, &mut result, receiver, question);
            result.push(character);
        }
    }
    flush(&mut word, &mut result, false, false);
    // The Kotlin LSP does not write `?` after a captured type
    // (`copyOf()` of `Array<out E>` is `Array<Captured(out E)>`).
    while let Some(at) = result.find("Captured(out ") {
        let Some(end) = result[at..].find(')').map(|end| at + end) else {
            break;
        };
        if result[end + 1..].starts_with('?') {
            result.remove(end + 1);
        }
        result.replace_range(at..at + "Captured".len(), "\u{1}");
    }
    // `T?` of an intersection is nullable in every part: `A? & B?`.
    for bound in written.values().filter(|bound| bound.contains(" & ")) {
        result = result.replace(&format!("{bound}?"), &format!("{}?", bound.replace(" & ", "? & ")));
    }
    // `T?` of a platform `T` is `JsonNode?`, not `JsonNode!?`.
    // A nullable type put in for a `T?` is written once nullable.
    result.replace('\u{1}', "Captured").replace("!?", "?").replace("?!", "?").replace("??", "?")
}

/// Whether `text` is a function type: an arrow outside every bracket
/// (`(A) -> B`), or one in parentheses made nullable (`((A) -> B)?`).
fn is_function_type_text(text: &str) -> bool {
    if text.starts_with('(') && text.ends_with(")?") {
        return true;
    }
    let mut depth = 0usize;
    let mut previous = ' ';
    for character in text.chars() {
        match character {
            '(' | '<' => depth += 1,
            '>' if previous == '-' => {
                if depth == 0 {
                    return true;
                }
            }
            ')' | '>' => depth = depth.saturating_sub(1),
            _ => {}
        }
        previous = character;
    }
    false
}

/// `text` without the `@Name ` and `@a.b.Name ` annotations written in it.
pub(super) fn without_annotations(text: &str) -> String {
    without_annotations_where(text, |_| true)
}

/// `text` without the annotations written in it whose name (`Name` or
/// `a.b.Name`, as written) `drop` accepts. Others stay as written.
pub(super) fn without_annotations_where(text: &str, drop: impl Fn(&str) -> bool) -> String {
    let mut result = String::with_capacity(text.len());
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character != '@' {
            result.push(character);
            continue;
        }
        let mut name = String::new();
        while let Some(&next) = characters.peek() {
            if next.is_alphanumeric() || next == '_' || next == '.' {
                name.push(next);
                characters.next();
            } else {
                break;
            }
        }
        if characters.peek() == Some(&' ') && !name.is_empty() && drop(&name) {
            characters.next();
        } else {
            result.push('@');
            result.push_str(&name);
        }
    }
    result
}

/// The type parameters an extension declares, each with the bounds written
/// for it inline (`<T : A>`) and in its `where` clause.
pub(super) fn bounds(declaration: &Declaration<'_>) -> Vec<(String, Vec<String>)> {
    let Some(parameters) = declaration.node.first("type_parameters") else {
        return Vec::new();
    };
    let mut declared: Vec<(String, Vec<String>)> = parameters
        .all("type_parameter")
        .filter_map(|parameter| {
            let name = parameter.first("identifier")?.text.clone();
            let bound = parameter
                .children
                .iter()
                .find(|child| is_type_node(child))
                .map(type_text);
            Some((name, bound.into_iter().collect()))
        })
        .collect();
    if let Some(constraints) = declaration.node.first("type_constraints") {
        for constraint in constraints.all("type_constraint") {
            let Some(name) = constraint.first("identifier") else {
                continue;
            };
            let Some(bound) = constraint.children.iter().find(|child| is_type_node(child)) else {
                continue;
            };
            if let Some((_, known)) = declared.iter_mut().find(|(known, _)| *known == name.text) {
                known.push(type_text(bound));
            }
        }
    }
    declared
}

/// What the type parameters of an extension stand for at the call site,
/// starting from what the receiver fixes (`fixed`). A parameter is fixed
/// by its bounds when:
///
/// - it is the receiver and its bound is a type of the receiver's family
///   (`C : Iterable<T>` of `onEachIndexed` fixes `T`);
/// - a fixed parameter is bounded by it (`T : S` of `reduceIndexed` makes
///   `S` what `T` is);
/// - its bound names fixed parameters and none that is not
///   (`C : MutableCollection<in T>`); a bound that names no parameter
///   (`A : Appendable` of `joinTo`) fixes nothing.
pub(super) fn call_site(
    declaration: &Declaration<'_>,
    fixed: &Bindings,
    family: &[Found<'_>],
) -> Written {
    let mut known = written(fixed);
    // A parameter the receiver gives at an `out` position of its class
    // (`T` of `Iterable<T>` given `Iterable<*>`) reads as that position's
    // upper bound, not as `*`.
    if let Some(receiver) = receiver_text(declaration) {
        let (base, arguments) = split_type(&receiver);
        if let Some(class) = family.iter().find(|class| class.name.text == base) {
            for (index, argument) in arguments.iter().enumerate() {
                let argument = without_variance(argument).trim_end_matches('?');
                if known.get(argument).is_some_and(|text| text == "*")
                    && let Some(bound) = covariant_upper_bound(class, index)
                {
                    // A parameter bounded by `Any` is never nullable, so a
                    // bound written from it has no `?` either.
                    let non_null = bounds(declaration)
                        .iter()
                        .any(|(name, bounds)| name == argument && bounds.iter().any(|bound| bound == "Any"));
                    let bound = if non_null { bound.trim_end_matches('?').to_owned() } else { bound };
                    known.insert(argument.to_owned(), bound);
                }
            }
        }
    }
    let declared = bounds(declaration);
    let names: Vec<&str> = declared.iter().map(|(name, _)| name.as_str()).collect();
    for (name, bounds) in &declared {
        if !fixed.contains_key(name) {
            continue;
        }
        for bound in bounds {
            let (base, arguments) = split_type(bound);
            let Some(at) = family.iter().position(|class| class.name.text == base) else {
                continue;
            };
            let class = &family[at];
            let parameters = type_parameter_names(class.node);
            for (index, argument) in arguments.iter().enumerate() {
                let argument = without_variance(argument);
                if !names.contains(&argument) || known.contains_key(argument) {
                    continue;
                }
                if let Some(actual) = parameters
                    .get(index)
                    .and_then(|parameter| class.bindings.get(parameter))
                {
                    // What a Java class passes to a supertype is a platform
                    // type for Kotlin (`Iterable<JsonNode!>` of `JsonNode`).
                    let mut actual = actual.clone();
                    if at > 0 && crate::feature::features(family[0].file.language).declares_platform_types() {
                        crate::feature::semantic::mark_platform(&mut actual);
                    }
                    // A star of an `out` parameter reads as its upper bound
                    // (`T` of `onEach` given `C : Iterable<T>` of `Iterable<*>`).
                    let mut text = kotlin_written(&actual);
                    if text == "*"
                        && let Some(bound) = covariant_upper_bound(class, index)
                    {
                        text = bound;
                    }
                    known.insert(argument.to_owned(), text);
                }
            }
        }
    }
    // Each round may fix what the next needs; there are as many rounds as
    // parameters at most.
    for _ in 0..declared.len() {
        let mut changed = false;
        for (name, bounds) in &declared {
            if known.contains_key(name) {
                continue;
            }
            let above = declared.iter().find(|(other, other_bounds)| {
                known.contains_key(other) && other_bounds.iter().any(|bound| bound == name)
            });
            if let Some((other, _)) = above {
                let text = known[other].clone();
                known.insert(name.clone(), text);
                changed = true;
                continue;
            }
            let [bound] = bounds.as_slice() else {
                continue;
            };
            let mentioned: Vec<&str> = words(bound)
                .filter(|word| names.contains(word))
                .collect();
            if !mentioned.is_empty() && mentioned.iter().all(|word| known.contains_key(*word)) {
                let text = substitute(bound, &known);
                known.insert(name.clone(), text);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    // A parameter bound by `Any` (`<T : Any>`) is never nullable, whatever
    // the receiver is: `Class<FqName>` for the `javaClass` of a `FqName?`.
    for (name, bounds) in &declared {
        if bounds.iter().any(|bound| bound == "Any")
            && let Some(text) = known.get_mut(name)
            && let Some(bare) = text.strip_suffix('?')
        {
            *text = bare.to_owned();
        }
    }
    // Only a parameter that stands for something is written.
    known.retain(|name, _| names.contains(&name.as_str()) || fixed.contains_key(name));
    known
}

/// A parameter the receiver of an extension takes as a nullable argument
/// (`B?` of `Either<A, B?>`) stands for a type parameter `P` of the code
/// calling it as `P & Any`, as the Kotlin LSP writes it: what is left of `P`
/// when `null` is taken away. `in_scope` names the type parameters the call
/// site sees.
pub(super) fn definitely_non_null(
    known: &mut Written,
    declared: &[(String, Vec<String>)],
    receiver: &str,
    in_scope: &[String],
) {
    let (_, arguments) = split_type(receiver);
    for argument in arguments {
        let Some(name) = without_variance(argument).strip_suffix('?') else {
            continue;
        };
        let Some(text) = known.get_mut(name) else {
            continue;
        };
        // A platform type (`JsonNode!`) of a Java signature is the plain one
        // once `null` is taken away.
        let platform = text.strip_suffix('!').filter(|bare| !bare.contains(['<', ' ', '(']));
        if let Some(bare) = platform.map(str::to_owned) {
            *text = bare;
        } else if in_scope.contains(text) {
            *text = format!("{text} & Any");
        } else if let Some(bare) = text
            .strip_suffix('?')
            .filter(|bare| !bare.contains(['(', ' ', '&']))
            .map(str::to_owned)
        {
            // `E?` met by a nullable argument (`List<Item?>`): `E` is what is
            // left once `null` is taken away.
            *text = bare;
        } else {
            continue;
        }
        // What a bound fixed from it says it too
        // (`C : MutableCollection<in T>`).
        for (other, bounds) in declared {
            if let [bound] = bounds.as_slice()
                && words(bound).any(|word| word == name)
                && known.contains_key(other)
            {
                let text = substitute(bound, known);
                known.insert(other.clone(), text);
            }
        }
    }
}

/// The parameters of `declaration` nothing fixes in `known`.
pub(super) fn unfixed(declaration: &Declaration<'_>, known: &Written) -> Vec<String> {
    bounds(declaration)
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| !known.contains_key(name))
        .collect()
}

/// `parameters` with a function type's result `R?` written `R` where `R` is
/// a parameter nothing fixes, as the Kotlin LSP writes it
/// (`transform: (Int, T) -> R?` of `mapIndexedNotNull`).
pub(super) fn unfixed_results(parameters: &str, unfixed: &[String]) -> String {
    let mut text = parameters.to_owned();
    for name in unfixed {
        let nullable = format!("-> {name}?");
        let mut result = String::with_capacity(text.len());
        let mut rest = text.as_str();
        while let Some(at) = rest.find(&nullable) {
            let end = at + nullable.len();
            let continues = rest[end..]
                .chars()
                .next()
                .is_some_and(|next| next.is_alphanumeric() || next == '_' || next == '.');
            result.push_str(&rest[..end - usize::from(!continues)]);
            rest = &rest[end..];
        }
        result.push_str(rest);
        text = result;
    }
    text
}

/// The result type `written` with a type argument `R?` written `R` where `R`
/// is a parameter nothing fixes, as the Kotlin LSP writes it (`zipWithNulls`:
/// `List<Pair<T?, R?>>` is `List<Pair<String?, R>>`).
pub(super) fn unfixed_result_arguments(written: &str, unfixed: &[String]) -> String {
    let mut result = written.to_owned();
    for name in unfixed {
        let nullable = format!("{name}?");
        let mut text = String::with_capacity(result.len());
        let mut rest = result.as_str();
        while let Some(at) = rest.find(&nullable) {
            let end = at + nullable.len();
            let opens = rest[..at].ends_with('<') || rest[..at].ends_with(", ");
            let closes = rest[end..].starts_with(',') || rest[end..].starts_with('>');
            text.push_str(&rest[..end - usize::from(opens && closes)]);
            rest = &rest[end..];
        }
        text.push_str(rest);
        result = text;
    }
    result
}

/// `Name<A, B<C>>` as `Name` and `[A, B<C>]`.
pub(super) fn split_type(text: &str) -> (&str, Vec<&str>) {
    let text = text.trim().trim_end_matches('?');
    let Some(open) = text.find('<') else {
        return (text, Vec::new());
    };
    let inner = &text[open + 1..text.rfind('>').unwrap_or(text.len())];
    let mut arguments = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (at, character) in inner.char_indices() {
        match character {
            '<' | '(' => depth += 1,
            '>' | ')' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                arguments.push(inner[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    arguments.push(inner[start..].trim());
    (&text[..open], arguments)
}

pub(super) fn without_variance(argument: &str) -> &str {
    argument
        .strip_prefix("in ")
        .or_else(|| argument.strip_prefix("out "))
        .unwrap_or(argument)
        .trim()
}

/// The words of a type as written.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|character: char| !(character.is_alphanumeric() || character == '_'))
        .filter(|word| !word.is_empty())
}

#[cfg(test)]
#[path = "star_projection_tests.rs"]
mod star_projection_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unfixed_nullable_result_is_written_without_its_question_mark() {
        let unfixed = vec!["R".to_owned()];
        assert_eq!(
            unfixed_results("(transform: (Int, String) -> R?)", &unfixed),
            "(transform: (Int, String) -> R)"
        );
        assert_eq!(
            unfixed_results("(transform: (String) -> Result?)", &unfixed),
            "(transform: (String) -> Result?)"
        );
    }

    #[test]
    fn an_unfixed_nullable_result_argument_is_written_without_its_question_mark() {
        let unfixed = vec!["R".to_owned()];
        assert_eq!(unfixed_result_arguments("List<Pair<String?, R?>>", &unfixed), "List<Pair<String?, R>>");
        assert_eq!(unfixed_result_arguments("List<Pair<R?, Rx?>>", &unfixed), "List<Pair<R, Rx?>>");
        assert_eq!(unfixed_result_arguments("R?", &unfixed), "R?");
    }

    #[test]
    fn a_nullable_argument_met_by_a_nullable_receiver_parameter_is_written_without_null() {
        let mut known = Written::from([("E".to_owned(), "Item?".to_owned())]);
        definitely_non_null(&mut known, &[], "List<E?>", &[]);
        assert_eq!(known["E"], "Item");
    }

    #[test]
    fn a_type_read_through_an_out_projection_is_captured() {
        let known = Written::from([("T".to_owned(), "out E".to_owned())]);
        assert_eq!(substitute("Iterator<T>", &known), "Iterator<Captured(out E)>");
        assert_eq!(substitute("(index: Int, value: T)", &known), "(index: Int, value: Captured(out E))");
    }

    #[test]
    fn an_annotation_on_a_type_is_not_written() {
        let none = Written::new();
        assert_eq!(substitute("List<@kotlin.internal.NoInfer R>", &none), "List<R>");
        assert_eq!(substitute("(element: @UnsafeVariance E)", &none), "(element: E)");
    }

    #[test]
    fn a_parameter_taken_as_nullable_is_written_without_null() {
        let mut known = Written::from([
            ("A".to_owned(), "L".to_owned()),
            ("B".to_owned(), "R".to_owned()),
        ]);
        definitely_non_null(&mut known, &[], "Either<A, B?>", &["L".to_owned(), "R".to_owned()]);
        assert_eq!(known["A"], "L");
        assert_eq!(known["B"], "R & Any");
        let mut known = Written::from([("B".to_owned(), "String".to_owned())]);
        definitely_non_null(&mut known, &[], "Either<A, B?>", &["R".to_owned()]);
        assert_eq!(known["B"], "String");
    }

    #[test]
    fn a_nested_type_anchored_with_its_package_is_written_after_its_outer_type() {
        // A nested class is named through the class that holds it. An
        // anchored qualifier holds the package too; the package is dropped.
        let mut written = Type::named("Builder");
        written.qualifier = Some("com.demo.api.Assertion".to_owned());
        written.arguments = vec![Type::named("E")];
        assert_eq!(kotlin_written(&written), "Assertion.Builder<E>");
        let mut outer = Type::named("Either");
        outer.qualifier = Some("Outer".to_owned());
        assert_eq!(kotlin_written(&outer), "Outer.Either");
        let mut packaged = Type::named("Shape");
        packaged.qualifier = Some("com.demo".to_owned());
        assert_eq!(kotlin_written(&packaged), "Shape");
    }

    #[test]
    fn a_type_is_split_at_its_top_level_arguments() {
        assert_eq!(
            split_type("MutableMap<in K, Pair<A, B>>?"),
            ("MutableMap", vec!["in K", "Pair<A, B>"])
        );
    }
}
