//! What the Kotlin compiler reports of Kotlin code that misuses a Java
//! class of the workspace: a call of a private method, an argument of the
//! wrong type, too many arguments to a constructor, a `String` result held
//! in an `Int`, and an abstract method a subclass leaves out.
//!
//! The check judges only a Java class that is a source of the workspace, has
//! no supertype, and declares the called name once. A Java type that has no
//! plain Kotlin name (a generic, an array, a class) is not judged. When the
//! check cannot be sure, it reports nothing.

use crate::feature::Problem;
use crate::feature::semantic::{FileView, Found, Snapshot};
use crate::language::Language;
use crate::parser::Syn;

pub(super) fn problems(snapshot: &Snapshot, file: &FileView) -> Vec<Problem> {
    let Some(file) = snapshot.file(&file.uri) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for node in file.tree.walk() {
        match node.kind.as_str() {
            "method_invocation" => {
                found.extend(call_problems(snapshot, file, node));
            }
            "local_variable_declaration" => {
                found.extend(initializer_problem(snapshot, file, node));
            }
            "class_declaration" => {
                found.extend(abstract_problem(snapshot, file, node));
            }
            _ => {}
        }
    }
    found
}

fn problem(at: &Syn, end: &Syn, code: &'static str, message: String) -> Problem {
    Problem {
        at: at.start,
        end: end.end,
        code,
        message,
        warning: false,
        unnecessary: false,
        data: None,
    }
}

/// The Kotlin name of a Java type written in a signature.
fn kotlin_type(written: &Syn) -> Option<&'static str> {
    Some(match (written.kind.as_str(), written.text.as_str()) {
        ("integral_type", "int") => "Int",
        ("integral_type", "long") => "Long",
        ("integral_type", "short") => "Short",
        ("integral_type", "byte") => "Byte",
        ("integral_type", "char") => "Char",
        ("floating_point_type", "double") => "Double",
        ("floating_point_type", "float") => "Float",
        ("boolean_type", _) => "Boolean",
        ("type_identifier", "String") => "String",
        _ => return None,
    })
}

fn has_modifier(declaration: &Syn, modifier: &str) -> bool {
    declaration
        .first("modifiers")
        .is_some_and(|modifiers| modifiers.children.iter().any(|part| part.kind == modifier))
}

fn has_supertype(class: &Syn) -> bool {
    class.children.iter().any(|part| {
        matches!(
            part.kind.as_str(),
            "superclass" | "super_interfaces" | "extends_interfaces" | "type_parameters"
        )
    })
}

/// The Java class `name` names, when it is a workspace class with no
/// supertype and no type parameter.
fn plain_java_class<'a>(
    snapshot: &'a Snapshot,
    file: &'a FileView,
    name: &str,
) -> Option<Found<'a>> {
    let found = snapshot.type_named(name, file)?;
    (found.file.language == Language::Java
        && !found.file.library
        && found.node.kind == "class_declaration"
        && found.name.text == name
        && !has_supertype(found.node))
    .then_some(found)
}

fn class_members(class: &Syn) -> Vec<&Syn> {
    class
        .first("class_body")
        .map(|body| body.children.iter().collect())
        .unwrap_or_default()
}

fn parameters(method: &Syn) -> Option<Vec<&Syn>> {
    let list = method.child("parameters")?;
    Some(
        list.children
            .iter()
            .filter(|part| part.kind.contains("parameter"))
            .collect(),
    )
}

fn call_problems(snapshot: &Snapshot, file: &FileView, call: &Syn) -> Option<Problem> {
    if file.language != Language::Kotlin {
        return None;
    }
    let name = call.child("name")?;
    let arguments = call.child("arguments")?;
    let passed: Vec<&Syn> = arguments
        .children
        .iter()
        .filter(|part| !matches!(part.kind.as_str(), "(" | ")" | ","))
        .collect();
    let Some(object) = call.child("object") else {
        return constructor_problem(snapshot, file, name, arguments, &passed);
    };
    let receiver = snapshot.type_of_expression(object, file)?;
    if receiver.dimensions > 0 || !receiver.arguments.is_empty() || receiver.nullable {
        return None;
    }
    let class = plain_java_class(snapshot, file, &receiver.name)?;
    let methods: Vec<&Syn> = class_members(class.node)
        .into_iter()
        .filter(|member| {
            member.kind == "method_declaration"
                && member
                    .child("name")
                    .is_some_and(|declared| declared.text == name.text)
        })
        .collect();
    let [method] = methods.as_slice() else {
        return None;
    };
    let declared = parameters(method)?;
    if method.child("type_parameters").is_some()
        || declared.iter().any(|parameter| {
            parameter.kind != "formal_parameter" || parameter.child("type").is_none()
        })
    {
        return None;
    }
    if has_modifier(method, "private") {
        if !declared.is_empty() {
            return None;
        }
        let result = kotlin_type(method.child("type")?)?;
        let owner = match package_of(class.file) {
            Some(package) => format!("{package}.{}", class.name.text),
            None => class.name.text.clone(),
        };
        return Some(problem(
            name,
            name,
            "INVISIBLE_REFERENCE",
            format!(
                "Cannot access 'fun {}(): {result}': it is private in '{owner}'.",
                name.text
            ),
        ));
    }
    if declared.len() != passed.len() {
        return None;
    }
    for (parameter, argument) in declared.iter().zip(&passed) {
        let expected = kotlin_type(parameter.child("type")?)?;
        let actual = literal_type(argument)?;
        if actual != expected && !(is_number(actual) && is_number(expected)) {
            return Some(problem(
                argument,
                argument,
                "ARGUMENT_TYPE_MISMATCH",
                format!(
                    "Argument type mismatch: actual type is '{actual}', but '{expected}' was expected."
                ),
            ));
        }
    }
    None
}

fn is_number(name: &str) -> bool {
    matches!(
        name,
        "Int" | "Long" | "Short" | "Byte" | "Double" | "Float" | "Char"
    )
}

/// The type of a literal, when the literal has one type only. An integer
/// literal may take any number type, so it is judged against `String` and
/// `Boolean` alone.
fn literal_type(argument: &Syn) -> Option<&'static str> {
    match argument.kind.as_str() {
        "string_literal" if !argument.text.contains('$') => Some("String"),
        "true" | "false" => Some("Boolean"),
        "decimal_integer_literal" => Some("Int"),
        "decimal_floating_point_literal" => Some("Double"),
        _ => None,
    }
}

fn package_of(file: &FileView) -> Option<String> {
    let declaration = file.tree.first("package_declaration")?;
    let name = declaration
        .children
        .iter()
        .find(|part| part.kind != "package")?;
    Some(name.text.clone())
}

/// `Circle(1.0, 2.0)` of a class with one constructor.
fn constructor_problem(
    snapshot: &Snapshot,
    file: &FileView,
    name: &Syn,
    _arguments: &Syn,
    passed: &[&Syn],
) -> Option<Problem> {
    let class = plain_java_class(snapshot, file, &name.text)?;
    // A Kotlin function of the same name would be called instead.
    if file.tree.walk().into_iter().any(|node| {
        node.kind == "method_declaration"
            && node
                .child("name")
                .is_some_and(|declared| declared.text == name.text)
    }) {
        return None;
    }
    let constructors: Vec<&Syn> = class_members(class.node)
        .into_iter()
        .filter(|member| member.kind == "constructor_declaration")
        .collect();
    let [constructor] = constructors.as_slice() else {
        return None;
    };
    let declared = parameters(constructor)?;
    if has_modifier(constructor, "private")
        || declared
            .iter()
            .any(|parameter| parameter.kind != "formal_parameter")
        || passed.len() <= declared.len()
        || passed
            .iter()
            .any(|argument| argument.kind.contains("assignment"))
    {
        return None;
    }
    let mut listed = Vec::new();
    for parameter in &declared {
        let written = kotlin_type(parameter.child("type")?)?;
        listed.push(format!("{}: {written}", parameter.child("name")?.text));
    }
    let extra = passed[declared.len()];
    Some(problem(
        extra,
        extra,
        "TOO_MANY_ARGUMENTS",
        format!(
            "Too many arguments for 'constructor({}): {}'.",
            listed.join(", "),
            class.name.text
        ),
    ))
}

/// `val size: Int = circle.name()` of a Java `String name()`.
fn initializer_problem(snapshot: &Snapshot, file: &FileView, declaration: &Syn) -> Option<Problem> {
    if file.language != Language::Kotlin {
        return None;
    }
    let written = declaration.child("type")?;
    if written.kind != "type_identifier" || written.children.iter().any(|part| part.kind == "?") {
        return None;
    }
    let expected = written.text.as_str();
    if !(is_number(expected) && expected != "Char") && expected != "Boolean" {
        return None;
    }
    let value = declaration.child("declarator")?.child("value")?;
    if value.kind != "method_invocation" {
        return None;
    }
    let name = value.child("name")?;
    let object = value.child("object")?;
    let receiver = snapshot.type_of_expression(object, file)?;
    if receiver.dimensions > 0 || !receiver.arguments.is_empty() || receiver.nullable {
        return None;
    }
    let class = plain_java_class(snapshot, file, &receiver.name)?;
    let methods: Vec<&Syn> = class_members(class.node)
        .into_iter()
        .filter(|member| {
            member.kind == "method_declaration"
                && member
                    .child("name")
                    .is_some_and(|declared| declared.text == name.text)
        })
        .collect();
    let [method] = methods.as_slice() else {
        return None;
    };
    if method.child("type_parameters").is_some()
        || has_modifier(method, "private")
        || kotlin_type(method.child("type")?)? != "String"
    {
        return None;
    }
    Some(problem(
        name,
        name,
        "INITIALIZER_TYPE_MISMATCH",
        format!("Initializer type mismatch: expected '{expected}', actual 'String!'."),
    ))
}

/// `class Square : Shape()` of a Java abstract class with one abstract method.
fn abstract_problem(snapshot: &Snapshot, file: &FileView, class: &Syn) -> Option<Problem> {
    if file.language != Language::Kotlin || class.first("modifiers").is_some() {
        return None;
    }
    let keyword = class.first("class")?;
    let name = class.child("name")?;
    let supers = class.first("super_interfaces")?;
    let [base] = supers.children.as_slice() else {
        return None;
    };
    // `Shape()` is a superclass; `Shape` is an interface.
    if base.kind != "type_identifier" || !supers.text.trim_end().ends_with("()") {
        return None;
    }
    let parent = snapshot.type_named(&base.text, file)?;
    if parent.file.language != Language::Java
        || parent.file.library
        || parent.node.kind != "class_declaration"
        || parent.name.text != base.text
        || !has_modifier(parent.node, "abstract")
        || has_supertype(parent.node)
    {
        return None;
    }
    let members = class_members(parent.node);
    let abstract_methods: Vec<&Syn> = members
        .iter()
        .copied()
        .filter(|member| member.kind == "method_declaration" && has_modifier(member, "abstract"))
        .collect();
    let [method] = abstract_methods.as_slice() else {
        return None;
    };
    let method_name = method.child("name")?;
    if !parameters(method)?.is_empty()
        || class_members(class).iter().any(|member| {
            member.walk().iter().any(|part| {
                part.kind == "identifier"
                    && part.field.as_deref() == Some("name")
                    && part.text == method_name.text
            })
        })
    {
        return None;
    }
    let result = kotlin_type(method.child("type")?)?;
    Some(problem(
        keyword,
        name,
        "ABSTRACT_CLASS_MEMBER_NOT_IMPLEMENTED",
        format!(
            "Class '{}' is not abstract and does not implement abstract base class member:\nfun {}(): {result}",
            name.text, method_name.text
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::syntax;
    use std::sync::Arc;
    use tower_lsp::lsp_types::Url;

    fn view(uri: &str, language: Language, text: &str) -> FileView {
        FileView {
            uri: Url::parse(uri).expect("a url"),
            language,
            text: Arc::new(text.to_owned()),
            tree: Arc::new(syntax(language).tree(text)),
            library: false,
        }
    }

    fn codes(java: &str, kotlin: &str) -> Vec<&'static str> {
        let main = view("file:///demo/Main.kt", Language::Kotlin, kotlin);
        let snapshot = Snapshot::new(vec![
            view("file:///demo/Circle.java", Language::Java, java),
            main.clone(),
        ]);
        let file = snapshot.file(&main.uri).expect("the file");
        problems(&snapshot, file)
            .into_iter()
            .map(|p| p.code)
            .collect()
    }

    const CIRCLE: &str = "package demo;\npublic class Circle {\n    public Circle(double r) {}\n    public Circle scale(int f) { return this; }\n    public String name() { return \"\"; }\n    private int hidden() { return 1; }\n}\n";

    #[test]
    fn a_correct_call_is_not_reported() {
        let kotlin = "package demo\n\nfun run(c: Circle): Circle {\n    val n: String = c.name()\n    val d = Circle(1.0)\n    return c.scale(2)\n}\n";
        assert!(codes(CIRCLE, kotlin).is_empty());
    }

    #[test]
    fn a_wrong_call_is_reported() {
        let kotlin = "package demo\n\nfun run(c: Circle): Int {\n    val n: Int = c.name()\n    Circle(1.0, 2.0)\n    c.scale(\"x\")\n    return c.hidden()\n}\n";
        assert_eq!(
            codes(CIRCLE, kotlin),
            vec![
                "INITIALIZER_TYPE_MISMATCH",
                "TOO_MANY_ARGUMENTS",
                "ARGUMENT_TYPE_MISMATCH",
                "INVISIBLE_REFERENCE"
            ]
        );
    }

    #[test]
    fn an_overloaded_method_is_not_judged() {
        let java = "package demo;\npublic class Circle {\n    public void put(int a) {}\n    public void put(String a) {}\n}\n";
        let kotlin = "package demo\n\nfun run(c: Circle) {\n    c.put(\"x\")\n}\n";
        assert!(codes(java, kotlin).is_empty());
    }

    #[test]
    fn an_implemented_abstract_method_is_not_reported() {
        let java =
            "package demo;\npublic abstract class Shape {\n    public abstract double area();\n}\n";
        let kotlin =
            "package demo\n\nclass Square : Shape() {\n    override fun area(): Double = 1.0\n}\n";
        assert!(codes(java, kotlin).is_empty());
    }
}
