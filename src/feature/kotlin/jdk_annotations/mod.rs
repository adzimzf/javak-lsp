//! The external annotations IntelliJ keeps for the JDK (`@NotNull`,
//! `@Nullable`, `@NonNls`, `@Contract(…)`): the Kotlin LSP shows them in the
//! Java header of a JDK method and reads a platform type from them
//! (`String` where `@NotNull`, `String?` where `@Nullable`).
//!
//! The data is read-only text in the binary (`table.rs`, from JetBrains'
//! `intellij.java.jdkAnnotations`, Apache-2.0). Nothing is parsed or held
//! until a hover asks for a method, and then only its package's file is
//! scanned.

mod table;

/// What the external annotations say of one method.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Annotations {
    /// Annotations written on a line above the modifiers, in file order
    /// (`@NonNls`, `@Contract(pure = true)`).
    pub declaration: Vec<String>,
    /// The nullness of the return type (`@NotNull` or `@Nullable`), written
    /// before the type.
    pub nullness: Option<&'static str>,
    /// The nullness of each parameter, in order, where the file lists it.
    pub parameters: Vec<Option<&'static str>>,
    /// The type arguments of the return type (counted from 1) the file
    /// marks `@NotNull`: `Comparator<T>` with `typePath="/1"` is
    /// `Comparator<T & Any>`.
    pub not_null_arguments: Vec<usize>,
}

/// The annotations of method `name` of class `class` (qualified, nested
/// classes joined by `.`) whose parameter types are `parameters` as the
/// source writes them. `None` where the file has no entry for it.
pub(super) fn of_method(class: &str, name: &str, parameters: &[String]) -> Option<Annotations> {
    let package = package_of(class)?;
    let (_, text) = table::PACKAGES.iter().find(|(known, _)| *known == package)?;
    let prefix = format!("{class} ");
    // The file lists a method by its own item (`<header>`, for the return
    // type and `@Contract`) and by one item per annotated parameter
    // (`<header> <index>`); a method may have only the latter.
    let mut matched: Option<(String, Annotations)> = None;
    for item in items(text) {
        // The file quotes a name with `'` or, where it holds one, `"`.
        let quote = item.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
        let (header, body) = item[1..].split_once(&format!("{quote}>"))?;
        let header = unescape(header);
        let Some(signature) = header.strip_prefix(&prefix) else {
            continue;
        };
        let (signature, own) = match signature.rsplit_once(") ") {
            Some((signature, index)) if index.bytes().all(|b| b.is_ascii_digit()) => {
                (format!("{signature})"), false)
            }
            _ => (signature.to_owned(), true),
        };
        let Some((before, rest)) = signature.split_once('(') else {
            continue;
        };
        if before.rsplit(' ').next() != Some(name) {
            continue;
        }
        let listed = split_types(rest.trim_end_matches(')'));
        if listed.len() != parameters.len()
            || !listed
                .iter()
                .zip(parameters)
                .all(|(listed, written)| erased(listed) == erased(written))
        {
            continue;
        }
        if own {
            let found = read_item(body.split("</item>").next().unwrap_or(""));
            matched = Some((header, found));
            break;
        }
        if matched.is_none() {
            matched = Some((format!("{prefix}{signature}"), Annotations::default()));
        }
    }
    let (header, mut found) = matched?;
    found.parameters = (0..parameters.len())
        .map(|index| parameter_nullness(text, &header, index))
        .collect();
    Some(found)
}

/// The annotations of field `name` of class `class`; `None` where the file
/// has no entry for it.
pub(super) fn of_field(class: &str, name: &str) -> Option<Annotations> {
    let package = package_of(class)?;
    let (_, text) = table::PACKAGES.iter().find(|(known, _)| *known == package)?;
    let wanted = format!("{class} {name}");
    items(text).find_map(|item| {
        let quote = item.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
        let (header, body) = item[1..].split_once(&format!("{quote}>"))?;
        (unescape(header) == wanted)
            .then(|| read_item(body.split("</item>").next().unwrap_or("")))
    })
}

/// The nullness the file gives parameter `index` of the method whose item
/// is named `header`: its own item, named `<header> <index>`.
fn parameter_nullness(text: &str, header: &str, index: usize) -> Option<&'static str> {
    for item in items(text) {
        let quote = item.chars().next().filter(|c| matches!(c, '\'' | '"'))?;
        let (name, body) = item[1..].split_once(&format!("{quote}>"))?;
        if unescape(name) == format!("{header} {index}") {
            return read_item(body.split("</item>").next().unwrap_or("")).nullness;
        }
    }
    None
}

/// The text after `name=` of each `<item`: IntelliJ's files sometimes put
/// the name on a line of its own.
fn items(text: &str) -> impl Iterator<Item = &str> {
    text.split("<item").skip(1).filter_map(|chunk| chunk.trim_start().strip_prefix("name="))
}

fn package_of(class: &str) -> Option<&str> {
    let mut end = 0;
    for segment in class.split('.') {
        if segment.starts_with(|c: char| c.is_uppercase()) {
            break;
        }
        end += segment.len() + 1;
    }
    (end > 0).then(|| &class[..end - 1])
}

fn read_item(body: &str) -> Annotations {
    let mut found = Annotations::default();
    let mut rest = body;
    while let Some(at) = rest.find("<annotation ") {
        rest = &rest[at + "<annotation ".len()..];
        let Some(tag_end) = rest.find('>') else {
            break;
        };
        let tag = &rest[..tag_end];
        let self_closed = tag.ends_with('/');
        let inner_end = if self_closed {
            0
        } else {
            rest.find("</annotation>").unwrap_or(rest.len())
        };
        let inner = if self_closed {
            ""
        } else {
            &rest[tag_end + 1..inner_end.max(tag_end + 1)]
        };
        rest = &rest[if self_closed { tag_end } else { inner_end }..];
        // An annotation on a type argument or an array element is not the
        // method's own.
        if let Some(path) = attribute(tag, "typePath") {
            let on_argument = path.strip_prefix('/').and_then(|number| number.parse().ok());
            if let Some(number) = on_argument
                && attribute(tag, "name").is_some_and(|full| full.ends_with(".NotNull"))
            {
                found.not_null_arguments.push(number);
            }
            continue;
        }
        let Some(full) = attribute(tag, "name") else {
            continue;
        };
        let simple = full.rsplit('.').next().unwrap_or(full);
        match simple {
            "NotNull" => found.nullness = Some("@NotNull"),
            "Nullable" => found.nullness = Some("@Nullable"),
            _ => found.declaration.push(render(simple, inner)),
        }
    }
    found
}

/// `@Contract(pure = true)`, `@Contract(value = "_ -> param1", pure = true)`.
fn render(simple: &str, inner: &str) -> String {
    let mut values = Vec::new();
    let mut rest = inner;
    while let Some(at) = rest.find("<val ") {
        rest = &rest[at + "<val ".len()..];
        let Some(end) = rest.find("/>") else { break };
        let tag = &rest[..end];
        if let (Some(name), Some(value)) = (attribute(tag, "name"), attribute(tag, "val")) {
            let value = unescape(value);
            values.push(format!("{name} = {value}"));
        }
        rest = &rest[end..];
    }
    if values.is_empty() {
        format!("@{simple}")
    } else {
        format!("@{simple}({})", values.join(", "))
    }
}

fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let key = format!("{name}=");
    let mut from = 0;
    while let Some(at) = tag[from..].find(&key) {
        let start = from + at;
        let preceded = start == 0 || tag.as_bytes()[start - 1] == b' ';
        let value = &tag[start + key.len()..];
        if preceded && let Some(quote) = value.chars().next().filter(|c| matches!(c, '\'' | '"')) {
            let value = &value[1..];
            return value.find(quote).map(|end| &value[..end]);
        }
        from = start + key.len();
    }
    None
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// The types of a parameter list, split at the commas outside `<…>`.
fn split_types(list: &str) -> Vec<String> {
    let mut types = Vec::new();
    let (mut depth, mut from) = (0i32, 0);
    for (at, character) in list.char_indices() {
        match character {
            '<' => depth += 1,
            '>' => depth -= 1,
            ',' if depth == 0 => {
                types.push(list[from..at].trim().to_string());
                from = at + 1;
            }
            _ => {}
        }
    }
    let last = list[from..].trim();
    if !last.is_empty() {
        types.push(last.to_string());
    }
    types
}

/// A type without its type arguments and qualifier (`java.util.List<T>[]`
/// → `List[]`); a varargs `T...` is an array.
fn erased(written: &str) -> String {
    let mut plain = String::new();
    let mut depth = 0;
    for character in written.chars() {
        match character {
            '<' => depth += 1,
            '>' => depth -= 1,
            _ if depth == 0 => plain.push(character),
            _ => {}
        }
    }
    let plain = plain.trim().replace("...", "[]");
    let (name, arrays) = match plain.find('[') {
        Some(at) => (plain[..at].trim(), plain[at..].replace(' ', "")),
        None => (plain.as_str(), String::new()),
    };
    format!("{}{arrays}", name.rsplit('.').next().unwrap_or(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_getter() {
        let found = of_method("java.lang.StackTraceElement", "getClassName", &[]).unwrap();
        assert_eq!(found.declaration, vec!["@NonNls"]);
        assert_eq!(found.nullness, Some("@NotNull"));
    }

    #[test]
    fn reads_a_contract() {
        let found = of_method("java.lang.Thread", "getId", &[]).unwrap();
        assert_eq!(found.declaration, vec!["@Contract(pure = true)"]);
    }

    #[test]
    fn matches_parameters_by_erased_name() {
        assert!(of_method("java.lang.String", "String", &["byte[]".into()]).is_some());
        assert!(of_method("java.lang.String", "String", &["int".into()]).is_none());
    }
}
