//! How Java declares an entry point.

use super::EntryPoints;
use crate::parser::Syn;

pub(super) struct Java;

impl EntryPoints for Java {
    fn top_level_main(&self, _node: &Syn) -> bool {
        false
    }

    fn facade_name(&self, _file_name: &str, _tree: &Syn) -> Option<String> {
        None
    }

    fn mains_in<'t>(&self, _declaration: &'t Syn, member: &'t Syn) -> Vec<&'t Syn> {
        if is_java_main(member) {
            vec![member]
        } else {
            Vec::new()
        }
    }
}

/// `public static void main(String[] args)` or `(String... args)`.
fn is_java_main(member: &Syn) -> bool {
    if member.kind != "method_declaration"
        || member.child("name").is_none_or(|name| name.text != "main")
    {
        return false;
    }
    let is_static = member.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .children
            .iter()
            .any(|modifier| modifier.kind == "static")
    });
    let returns_void = member
        .child("type")
        .is_some_and(|returned| returned.kind == "void_type");
    let parameters: Vec<&Syn> = member
        .child("parameters")
        .map(|list| {
            list.children
                .iter()
                .filter(|node| node.kind == "formal_parameter" || node.kind == "spread_parameter")
                .collect()
        })
        .unwrap_or_default();
    let takes_strings = match parameters.as_slice() {
        [parameter] if parameter.kind == "spread_parameter" => parameter
            .first("type_identifier")
            .is_some_and(|name| is_string(&name.text)),
        [parameter] => parameter.child("type").is_some_and(|written| {
            written.kind == "array_type"
                && written
                    .child("element")
                    .is_some_and(|element| is_string(&element.text))
                && written
                    .child("dimensions")
                    .is_some_and(|dimensions| dimensions.text.matches('[').count() == 1)
        }),
        _ => false,
    };
    is_static && returns_void && takes_strings
}

fn is_string(name: &str) -> bool {
    name == "String" || name == "java.lang.String"
}
