//! The name a new local variable is given, as JDT suggests it.

use super::java::Context;
use super::templates::decapitalized;
use super::text::JAVA_KEYWORDS;
use crate::feature::semantic::Type;
use crate::parser::Syn;

/// The name a variable taking `expression` is given: a call's method
/// name, a variable's or a field's own name (`Codes.NOT_FOUND` is
/// `notFound`), else a name from the type. `in_argument`: jdtls keeps a name that is taken.
pub(super) fn suggested_name(
    context: &Context<'_>,
    expression: &Syn,
    written_type: Option<&Type>,
    in_argument: bool,
) -> String {
    let named = match expression.kind.as_str() {
        "method_invocation" => expression
            .child("name")
            .map(|name| name_from_method(&name.text)),
        "field_access" => expression
            .child("field")
            .map(|field| name_of_variable(&field.text)),
        "identifier" => Some(name_of_variable(&expression.text)),
        // A plain name the parser read as something else (a type's
        // qualifier in code that is not finished) stays as written.
        _ => Some(expression.text.clone())
            .filter(|text| is_plain_name(text))
            .or_else(|| written_type.and_then(name_from_type)),
    };
    let taken = if in_argument {
        Vec::new()
    } else {
        context
            .snapshot
            .names_in_scope(context.file, expression.start)
    };
    unused_name(&named.unwrap_or_else(|| "value".to_owned()), &taken)
}

/// `base`, or it with the first number from 2 that no local or parameter
/// in scope has: JLS 6.4 forbids to declare such a name again. A field's
/// name is free (JLS 6.4.1). A keyword is no name (JLS 3.9): JDT starts
/// its numbers at 1.
fn unused_name(base: &str, taken: &[String]) -> String {
    let keyword = base == "super" || JAVA_KEYWORDS.contains(&base);
    let mut number = 1;
    let mut name = if keyword {
        format!("{base}{number}")
    } else {
        base.to_owned()
    };
    while taken.contains(&name) {
        number += 1;
        name = format!("{base}{number}");
    }
    name
}

/// A variable or field's name as a new local's: a constant's loses its
/// underscores for camel case, any other stays.
fn name_of_variable(name: &str) -> String {
    if name.contains(char::is_lowercase) || !name.contains(char::is_uppercase) {
        name.to_owned()
    } else {
        camel_case_of_constant(name)
    }
}

/// `NTH_AB` is `nthAb`.
pub(super) fn camel_case_of_constant(constant: &str) -> String {
    let mut name = String::with_capacity(constant.len());
    for word in constant.split('_').filter(|word| !word.is_empty()) {
        let mut characters = word.chars();
        if let Some(first) = characters.next() {
            if name.is_empty() {
                name.extend(first.to_lowercase());
            } else {
                name.extend(first.to_uppercase());
            }
            name.push_str(&characters.as_str().to_lowercase());
        }
    }
    name
}

/// The verbs JDT drops from a method's name to name a variable
/// (`StubUtility.KNOWN_METHOD_NAME_PREFIXES` in jdt.core.manipulation).
const KNOWN_METHOD_NAME_PREFIXES: [&str; 17] = [
    "get", "is", "to", "create", "load", "find", "build", "generate", "prepare", "parse",
    "current", "read", "resolve", "retrieve", "make", "add", "extract",
];

/// The name JDT takes from a method's name: `getName` is `name`,
/// `currentThread` is `thread`. A prefix must end at an upper-case
/// letter, so `trim` and `emptyList` keep their names; a name that is
/// only the prefix (`make`) is kept too.
fn name_from_method(method: &str) -> String {
    for prefix in KNOWN_METHOD_NAME_PREFIXES {
        if let Some(rest) = method
            .strip_prefix(prefix)
            .filter(|rest| rest.starts_with(char::is_uppercase))
        {
            return decapitalized(rest);
        }
    }
    method.to_owned()
}

/// Whether `text` is one name, and no literal (JLS 3.8).
fn is_plain_name(text: &str) -> bool {
    text.starts_with(|first: char| !first.is_numeric())
        && !matches!(text, "true" | "false" | "null")
        && text
            .chars()
            .all(|character| character.is_alphanumeric() || character == '_')
}

/// The name JDT takes from a type's name: a primitive's first letter
/// (`int` is `i`), else the simple name with its leading capitals in
/// lower case (`URLConnection` is `urlConnection`). An array has none.
fn name_from_type(written: &Type) -> Option<String> {
    if written.dimensions > 0 {
        return None;
    }
    let simple = written.name.rsplit('.').next()?;
    if matches!(
        simple,
        "boolean" | "byte" | "short" | "char" | "int" | "long" | "float" | "double"
    ) {
        return Some(simple[..1].to_owned());
    }
    let characters: Vec<char> = simple.chars().collect();
    let mut capitals = characters
        .iter()
        .take_while(|character| character.is_uppercase())
        .count();
    // The last capital before a lower-case letter starts the next word.
    if capitals > 1
        && characters
            .get(capitals)
            .is_some_and(|next| next.is_lowercase())
    {
        capitals -= 1;
    }
    let (first, rest) = characters.split_at(capitals);
    let name: String = first
        .iter()
        .flat_map(|character| character.to_lowercase())
        .chain(rest.iter().copied())
        .collect();
    Some(name).filter(|name| !name.is_empty())
}

#[cfg(test)]
mod tests {
    use super::{is_plain_name, name_from_type, name_of_variable, unused_name};
    use crate::feature::semantic::Type;

    #[test]
    fn a_variable_is_named_from_its_type() {
        let named = |name: &str| {
            name_from_type(&Type {
                name: name.to_owned(),
                ..Type::default()
            })
        };
        assert_eq!(named("Document").as_deref(), Some("document"));
        assert_eq!(named("java.lang.String").as_deref(), Some("string"));
        assert_eq!(named("OutputSettings").as_deref(), Some("outputSettings"));
        assert_eq!(named("URL").as_deref(), Some("url"));
        assert_eq!(named("URLConnection").as_deref(), Some("urlConnection"));
        assert_eq!(named("XMLIOThing").as_deref(), Some("xmlioThing"));
        assert_eq!(named("A_B").as_deref(), Some("a_B"));
        assert_eq!(named("int").as_deref(), Some("i"));
        assert!(is_plain_name("a") && is_plain_name("super"));
        assert!(!is_plain_name("42") && !is_plain_name("true") && !is_plain_name("\"a\""));
    }

    #[test]
    fn a_variable_is_named_as_jdtls_names_it() {
        assert_eq!(name_of_variable("auth"), "auth");
        assert_eq!(name_of_variable("myField"), "myField");
        assert_eq!(name_of_variable("UNAUTHORIZED"), "unauthorized");
        assert_eq!(name_of_variable("NOT_FOUND"), "notFound");
        assert_eq!(name_of_variable("_"), "_");
    }

    #[test]
    fn a_local_or_a_parameter_takes_a_name() {
        let taken = ["auth".to_owned(), "auth2".to_owned()];
        assert_eq!(unused_name("auth", &[]), "auth");
        assert_eq!(unused_name("auth", &taken[..1]), "auth2");
        assert_eq!(unused_name("auth", &taken), "auth3");
        assert_eq!(unused_name("super", &[]), "super1");
        assert_eq!(unused_name("default", &[]), "default1");
    }
}
