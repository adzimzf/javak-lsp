//! What hover shows of a constructor of a Java class of the JDK, for a
//! Kotlin file: the Java header, then the class and the constructor as
//! Kotlin sees them.

use crate::feature::semantic::Found;
use crate::parser::Syn;

use super::java_hover::{class_kotlin, collapsed, kotlin_type, modifier_words};

/// The Java header and the Kotlin text of the constructor `found`, which
/// `owner` declares.
pub(super) fn view(found: &Found, owner: &Found) -> Option<(String, String)> {
    let node = found.node;
    let mut parameters = Vec::new();
    let mut kotlin_parameters = Vec::new();
    for parameter in node
        .child("parameters")?
        .children
        .iter()
        .filter(|parameter| parameter.kind == "formal_parameter")
    {
        parameters.push(collapsed(&parameter.text));
        kotlin_parameters.push(format!(
            "{}: {}",
            parameter.child("name")?.text,
            kotlin_type(&parameter.child("type")?.text)
        ));
    }
    let mut words = modifier_words(node);
    words.push(format!("{}({})", found.name.text, parameters.join(", ")));
    let mut header = words.join(" ");
    if is_pure(node) {
        header.insert_str(0, "@Contract(pure = true) \n");
    }
    let kotlin = format!(
        "{}\nconstructor({})",
        class_kotlin(owner.node)?,
        kotlin_parameters.join(", ")
    );
    Some((header, kotlin))
}

/// IntelliJ infers `@Contract(pure = true)` for a constructor whose body only
/// assigns fields a new object, a name or a literal.
fn is_pure(constructor: &Syn) -> bool {
    let Some(body) = constructor.child("body") else {
        return false;
    };
    let mut statements = body
        .children
        .iter()
        .filter(|child| child.kind.ends_with("statement"))
        .peekable();
    statements.peek().is_some()
        && statements.all(|statement| {
            statement.kind == "expression_statement"
                && statement
                    .first("assignment_expression")
                    .and_then(|assignment| assignment.child("right"))
                    .is_some_and(|value| {
                        let text = value.text.trim();
                        text.strip_prefix("new ")
                            .map_or_else(
                                || text.chars().all(|c| c.is_alphanumeric() || c == '_'),
                                |created| created.ends_with("()") && created.matches('(').count() == 1,
                            )
                    })
        })
}
