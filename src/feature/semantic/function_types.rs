//! Function types (`T.() -> R`, `(T) -> R`, `suspend () -> R`) as the
//! receiver of an extension. A [`Type`] of one is named by its whole text.
//!
//! Kotlin specification, type system, function types: `T.() -> R` and
//! `(T) -> R` are one type; a function type is a subtype of another by the
//! variance of `FunctionN<in P, out R>`, and of `kotlin.Function<R>`; a
//! suspending function type is unrelated to a non-suspending one.

use super::{Bindings, FileView, Found, Snapshot, Type, parameters_of, type_of_node, type_parameter_names};
use crate::parser::Syn;

/// A function type read from its text.
struct Shape<'t> {
    suspends: bool,
    /// The receiver, where one is written, and then the parameters.
    parameters: Vec<&'t str>,
    /// The name written for each of `parameters`, where there is one.
    names: Vec<Option<&'t str>>,
    result: &'t str,
    /// Whether a receiver is written: the first of `parameters`.
    received: bool,
}

/// The parts of a function type with a receiver.
pub struct ReceiverFunction {
    pub receiver: String,
    pub parameters: Vec<String>,
    pub result: String,
}

/// The parts of the function type written `name`, suspending or not, where
/// it has a receiver (`A.(B) -> C`), its parameters without their names.
pub fn receiver_function(name: &str) -> Option<ReceiverFunction> {
    let name = without_parameter_names(name);
    let shape = shape(&name).filter(|shape| shape.received)?;
    let mut parameters = shape.parameters.iter().map(|parameter| (*parameter).to_owned());
    Some(ReceiverFunction {
        receiver: parameters.next()?,
        parameters: parameters.collect(),
        result: shape.result.to_owned(),
    })
}

/// Whether `name` is the name of a function type.
pub(super) fn is_function_type(name: &str) -> bool {
    name.contains("->")
}

/// The places in `text` outside every bracket: each byte offset and the
/// text from it on. An arrow's `>` closes nothing.
fn outside_brackets(text: &str) -> impl Iterator<Item = (usize, &str)> {
    let mut depth = 0usize;
    let mut previous = ' ';
    text.char_indices().filter_map(move |(at, character)| {
        let outside = depth == 0;
        match character {
            '(' | '<' => depth += 1,
            '>' if previous == '-' => {}
            ')' | '>' => depth = depth.saturating_sub(1),
            _ => {}
        }
        previous = character;
        outside.then(|| (at, &text[at..]))
    })
}

/// `text` without the parentheses around the whole of it.
fn unwrapped(text: &str) -> &str {
    let mut text = text.trim();
    while text.starts_with('(')
        && text.ends_with(')')
        && outside_brackets(text).nth(1).is_none()
    {
        text = text[1..text.len() - 1].trim();
    }
    text
}

fn shape(written: &str) -> Option<Shape<'_>> {
    let mut written = unwrapped(written);
    let suspends = match written.strip_prefix("suspend ") {
        Some(rest) => {
            written = unwrapped(rest);
            true
        }
        None => false,
    };
    let (arrow, _) = outside_brackets(written).find(|(_, rest)| rest.starts_with("->"))?;
    let (head, result) = (written[..arrow].trim(), written[arrow + 2..].trim());
    let (open, _) = outside_brackets(head)
        .filter(|(_, rest)| rest.starts_with('('))
        .last()?;
    let receiver = head[..open].trim().strip_suffix('.');
    let received = receiver.is_some();
    let list = head[open + 1..].strip_suffix(')')?;
    let mut parameters: Vec<&str> = receiver.into_iter().collect();
    let mut names: Vec<Option<&str>> = parameters.iter().map(|_| None).collect();
    let commas: Vec<usize> = outside_brackets(list)
        .filter(|(_, rest)| rest.starts_with(','))
        .map(|(at, _)| at)
        .collect();
    let starts = std::iter::once(0).chain(commas.iter().map(|at| at + 1));
    let ends = commas.iter().copied().chain([list.len()]);
    for (start, end) in starts.zip(ends) {
        let mut parameter = list[start..end].trim();
        // `(name: A) -> B`
        let mut name = None;
        if let Some((colon, _)) =
            outside_brackets(parameter).find(|(_, rest)| rest.starts_with(':'))
        {
            name = Some(parameter[..colon].trim()).filter(|name| !name.is_empty());
            parameter = parameter[colon + 1..].trim();
        }
        if !parameter.is_empty() {
            parameters.push(parameter);
            names.push(name);
        }
    }
    Some(Shape {
        suspends,
        parameters,
        names,
        result,
        received,
    })
}

/// The parameters (the receiver first, where one is written) and the result
/// of the function type written `name`, as written. A parameter is
/// `name: Type` where the type names it, else `pN: Type`. None where `name` is no
/// function type, or a suspending one, which has another `invoke`.
pub fn function_signature(name: &str) -> Option<(Vec<String>, String)> {
    shape(name)
        .filter(|shape| !shape.suspends)
        .map(|shape| signature_of(&shape))
}

/// The parameters and the result of the function type written `name`, a
/// suspending one too (`suspend () -> T` has the result `T`). For reading
/// what a type parameter is bound to; `function_signature` is the one for
/// the `invoke` of a value, which a suspending type does not have.
pub fn signature_ignoring_suspend(name: &str) -> Option<(Vec<String>, String)> {
    shape(name).map(|shape| signature_of(&shape))
}

/// Whether `name` is a suspending function type (`suspend () -> T`). A
/// suspending type is unrelated to a plain one, so it binds no parameter of a
/// plain function type (see `bind_function_types`).
pub fn is_suspending(name: &str) -> bool {
    shape(name).is_some_and(|shape| shape.suspends)
}

fn signature_of(shape: &Shape<'_>) -> (Vec<String>, String) {
    (
        shape
            .parameters
            .iter()
            .zip(&shape.names)
            .enumerate()
            .map(|(index, (parameter, name))| match name {
                Some(name) => format!("{name}: {parameter}"),
                None => format!("p{}: {parameter}", index + 1),
            })
            .collect(),
        shape.result.to_owned(),
    )
}

/// The function type `written` without the names of its parameters, at any
/// depth: `(name: Item) -> String` is `(Item) -> String`. The Kotlin LSP
/// writes the type a name stands for in the signature of an extension that
/// way, and keeps the names only in the `invoke` of the value.
pub fn without_parameter_names(written: &str) -> String {
    if !is_function_type(written) {
        return written.to_owned();
    }
    let characters: Vec<char> = written.chars().collect();
    let mut text = String::with_capacity(written.len());
    let mut at = 0;
    while at < characters.len() {
        if matches!(characters[at], '(' | ',') {
            text.push(characters[at]);
            at += 1;
            let start = at;
            while characters.get(at).is_some_and(|c| c.is_whitespace()) {
                at += 1;
            }
            let name = at;
            while characters.get(at).is_some_and(|c| c.is_alphanumeric() || *c == '_') {
                at += 1;
            }
            let mut after = at;
            while characters.get(after).is_some_and(|c| c.is_whitespace()) {
                after += 1;
            }
            if at > name && characters.get(after) == Some(&':') {
                at = after + 1;
                while characters.get(at).is_some_and(|c| c.is_whitespace()) {
                    at += 1;
                }
                // Keep the space a list had after its comma.
                if characters[start - 1] == ',' && start < name {
                    text.push(' ');
                }
            } else {
                at = start;
            }
        } else {
            text.push(characters[at]);
            at += 1;
        }
    }
    text
}

/// The type written in a declaration (`step: suspend () -> R = ...`): the text
/// after its first `:`, up to a default value. Unlike the shared `Type` it
/// keeps `suspend` and the `?` of a function type's result.
pub(super) fn declared_type_text(node: &Syn) -> Option<&str> {
    let (colon, _) = outside_brackets(&node.text).find(|(_, rest)| rest.starts_with(':'))?;
    let after = &node.text[colon + 1..];
    let end = outside_brackets(after)
        .find(|(_, rest)| rest.starts_with('='))
        .map_or(after.len(), |(at, _)| at);
    Some(after[..end].trim())
}

/// `written` without the parentheses and `?` of a nullable function type:
/// `(() -> R)?` is `() -> R`. A `?` after a bare function type is the one of
/// its result and stays.
fn without_nullable_wrapper(written: &str) -> &str {
    let written = written.trim();
    match written.strip_suffix('?') {
        Some(inner)
            if inner.starts_with('(')
                && inner.ends_with(')')
                && outside_brackets(inner).nth(1).is_none() =>
        {
            inner
        }
        _ => written,
    }
}

/// Binds the `introduced` names that the written function type `written`
/// has to the parts of the given function type `given`. Parameters are
/// paired by position and the results after them. A plain function may
/// stand for a suspending parameter, never the reverse. The parameter count
/// must match.
fn bind_function_types(
    written: &str,
    given: &str,
    introduced: &[String],
    bindings: &mut Bindings,
) {
    let (Some(written), Some(given)) = (
        shape(without_nullable_wrapper(written)),
        shape(without_nullable_wrapper(given)),
    ) else {
        return;
    };
    if given.suspends && !written.suspends || written.parameters.len() != given.parameters.len()
    {
        return;
    }
    let pairs = written
        .parameters
        .iter()
        .copied()
        .zip(given.parameters.iter().copied())
        .chain(std::iter::once((written.result, given.result)));
    for (declared, actual) in pairs {
        bind_part(declared, actual, introduced, bindings);
    }
}

/// Binds one declared part to its given part, where the declared part is
/// exactly `R` or `R?`. For `R?` one `?` is taken off the given part. A
/// final `?` of the bound type goes into `Type::nullable`, and the rest of
/// the text is its name.
fn bind_part(declared: &str, actual: &str, introduced: &[String], bindings: &mut Bindings) {
    let declared = declared.trim();
    let (name, declared_nullable) = match declared.strip_suffix('?') {
        Some(name) => (name.trim(), true),
        None => (declared, false),
    };
    if !introduced.iter().any(|parameter| parameter == name) || bindings.contains_key(name) {
        return;
    }
    let mut actual = actual.trim();
    if declared_nullable {
        actual = actual.strip_suffix('?').unwrap_or(actual).trim_end();
    }
    let (text, nullable) = match actual.strip_suffix('?') {
        Some(text) => (text.trim_end(), true),
        None => (actual, false),
    };
    if text.is_empty() {
        return;
    }
    bindings.insert(
        name.to_owned(),
        Type {
            nullable,
            ..Type::named(text)
        },
    );
}

/// `List` of `kotlin.collections.List<T>`.
fn simple_name(written: &str) -> &str {
    let bare = written.split('<').next().unwrap_or(written).trim();
    bare.rsplit('.').next().unwrap_or(bare)
}

impl Snapshot {
    /// How near an extension on `declared` is to a value of the function
    /// type `value`, or `None` where the extension does not apply or
    /// `declared` is neither a function type nor `Function`. `generics` are
    /// the type parameters `declared` may name.
    pub(super) fn function_receiver_rank(
        &self,
        value: &Type,
        declared: &Type,
        generics: &[String],
        from: &FileView,
    ) -> Option<usize> {
        if declared.name == "Function" {
            return Some(2);
        }
        if !is_function_type(&declared.name)
            || !self.written_subtype(&value.name, &declared.name, generics, from)
        {
            return None;
        }
        // One that names no type parameter is the more specific.
        let generic = declared
            .name
            .split(|character: char| !character.is_alphanumeric() && character != '_')
            .any(|word| generics.iter().any(|generic| generic == word));
        Some(usize::from(generic))
    }

    /// Binds the type parameters of `declaration` that a function-type
    /// argument of `call` fixes: `attempt(step)` with `step: suspend () -> Any?`
    /// binds `R` of `suspend () -> R` to `Any?` (Kotlin spec, Type inference:
    /// the result of a function type is a subtype of the declared one). Reads
    /// the arguments by position as `bound_among` does. Only a declared part
    /// that is exactly `R` or `R?` binds, and a binding already there stays.
    pub(crate) fn bound_by_function_arguments(
        &self,
        declaration: &Found<'_>,
        call: &Syn,
        from: &FileView,
        bindings: &mut Bindings,
    ) {
        if call.first("type_arguments").is_some() {
            return;
        }
        let Some(arguments) = call.child("arguments") else {
            return;
        };
        let passed: Vec<&Syn> = arguments
            .children
            .iter()
            .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
            .collect();
        let introduced = type_parameter_names(declaration.node);
        let parameters = parameters_of(declaration.node);
        for (index, argument) in passed.iter().enumerate() {
            let Some(parameter) = parameters.get(index) else {
                continue;
            };
            if parameter.kind == "spread_parameter"
                || matches!(
                    argument.kind.as_str(),
                    "lambda_expression" | "lambda_literal" | "anonymous_function"
                )
            {
                continue;
            }
            let Some(written) = parameter.child("type").and(declared_type_text(parameter)) else {
                continue;
            };
            if !is_function_type(written) {
                continue;
            }
            let Some(given) = self.type_of_expression(argument, from) else {
                continue;
            };
            if !is_function_type(&given.name) {
                continue;
            }
            // The shared `Type` of a function type keeps neither `suspend`
            // nor the `?` of its result, so the given text is read from
            // where the argument is declared.
            let declared_given = (argument.kind == "identifier")
                .then(|| self.name_in_scope(&argument.text, from, argument.start))
                .flatten()
                .filter(|found| {
                    found
                        .node
                        .child("type")
                        .is_some_and(|node| type_of_node(node).name == given.name)
                })
                .and_then(|found| declared_type_text(found.node).map(str::to_owned));
            let given_text = match declared_given {
                Some(text) => text,
                None if given.nullable => continue,
                None => given.name.clone(),
            };
            bind_function_types(written, &given_text, &introduced, bindings);
        }
    }

    /// Whether a value of the written type `sub` is one of `sup`. Yes where
    /// nothing tells: a type that is not known may be any.
    fn written_subtype(&self, sub: &str, sup: &str, generics: &[String], from: &FileView) -> bool {
        let (sub, sup) = (sub.trim(), sup.trim());
        if sub == sup || sup == "Any?" || sup == "*" || sub == "Nothing" {
            return true;
        }
        if sub.ends_with('?') && !sup.ends_with('?') {
            return generics.iter().any(|generic| generic == sup);
        }
        let (sub, sup) = (
            unwrapped(sub.trim_end_matches('?')),
            unwrapped(sup.trim_end_matches('?')),
        );
        if sub == sup || generics.iter().any(|generic| generic == sup) {
            return true;
        }
        match (shape(sub), shape(sup)) {
            (Some(sub), Some(sup)) => {
                sub.suspends == sup.suspends
                    && sub.parameters.len() == sup.parameters.len()
                    && sub
                        .parameters
                        .iter()
                        .zip(&sup.parameters)
                        .all(|(taken, given)| self.written_subtype(given, taken, generics, from))
                    && self.written_subtype(sub.result, sup.result, generics, from)
            }
            (Some(_), None) => matches!(simple_name(sup), "Any" | "Function"),
            (None, Some(_)) => false,
            (None, None) => {
                let (sub, sup) = (simple_name(sub), simple_name(sup));
                if sub == sup || sup == "Any" {
                    return true;
                }
                if sub == "Any" {
                    return false;
                }
                let family = self.builtin_family(&Type::named(sub), from);
                family.is_empty() || family.iter().any(|member| member.name.text == sup)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_a_type_with_a_receiver_has_one() {
        let function = super::receiver_function("suspend Holder<T>.(value: T) -> Unit").unwrap();
        assert_eq!(function.receiver, "Holder<T>");
        assert_eq!(function.parameters, ["T"]);
        assert_eq!(function.result, "Unit");
        assert!(super::receiver_function("(Holder) -> Unit").is_none());
        assert!(super::receiver_function("Holder").is_none());
    }

    #[test]
    fn a_function_type_loses_the_names_of_its_parameters() {
        use super::without_parameter_names as bare;
        assert_eq!(bare("(name: Item) -> String"), "(Item) -> String");
        assert_eq!(bare("(a: A, b: List<B>) -> C"), "(A, List<B>) -> C");
        assert_eq!(bare("((x: Int) -> Unit, y: Int) -> String"), "((Int) -> Unit, Int) -> String");
        assert_eq!(bare("T.(n: Int) -> R"), "T.(Int) -> R");
        assert_eq!(bare("(Item) -> String"), "(Item) -> String");
        assert_eq!(bare("List<String>"), "List<String>");
    }

    use tower_lsp::lsp_types::Url;

    use crate::indexer::Indexer;
    use crate::language::Language;
    use crate::parser::Position;

    /// The line of the declaration that `describe` of `use_site` means.
    fn described(declarations: &str, use_site: &str) -> Option<u32> {
        let source = format!("{declarations}{use_site}\n");
        let line = declarations.lines().count() as u32;
        let column = use_site.rfind("describe").expect("name in the use") as u32;
        let indexer = Indexer::new();
        let uri = Url::parse("file:///work/A.kt").unwrap();
        indexer.open(uri.clone(), source, Language::Kotlin);
        let snapshot = indexer.snapshot();
        snapshot
            .definition_at(&uri, Position { line, column })
            .map(|found| found.name.start.line)
    }

    const USE: &str = "fun <T, R> run(function: T.() -> R) = function.describe()";

    #[test]
    fn the_receiver_and_the_parameters_are_one_list() {
        let declared = "fun <A, B> ((A) -> B).describe() = 0\n";
        assert_eq!(described(declared, USE), Some(0));
        let declared = "fun <A, B> (A.() -> B).describe() = 0\n";
        let used = "fun <T, R> run(function: (T) -> R) = function.describe()";
        assert_eq!(described(declared, used), Some(0));
    }

    #[test]
    fn another_arity_or_a_suspending_type_does_not_apply() {
        let declared = "fun <A, B, C> ((A, B) -> C).describe() = 0
fun <A, B> (suspend A.() -> B).describe() = 0
fun <A, B> (A.() -> B).describe() = 0
";
        assert_eq!(described(declared, USE), Some(2));
    }

    #[test]
    fn a_function_type_is_a_function() {
        let declared = "fun Function<*>.describe() = 0\n";
        assert_eq!(described(declared, USE), Some(0));
    }

    #[test]
    fn a_result_is_covariant_and_a_parameter_contravariant() {
        let used = "fun run(function: (String) -> Int) = function.describe()";
        let declared = "fun ((String) -> Any).describe() = 0\n";
        assert_eq!(described(declared, used), Some(0));
        let declared = "fun ((Any) -> Int).describe() = 0
fun ((String) -> Int).describe() = 0
";
        assert_eq!(described(declared, used), Some(1));
    }

    #[test]
    fn a_property_extends_a_function_type() {
        let declared = "val <A, B> ((A) -> B).describe: Int get() = 0\n";
        let used = "fun <T, R> run(function: T.() -> R) = function.describe";
        assert_eq!(described(declared, used), Some(0));
    }
}
