//! Where a Java declaration of a library source file is in the class view of
//! its class ([`crate::dependency_sync::class_view`]).

use std::path::Path;

use crate::dependency_sync::class_view::{Member, Place};
use crate::feature::semantic::{Found, is_type_declaration, path_to};
use crate::parser::Syn;

/// A declaration as a [`Place`] names it.
pub(crate) struct Wanted {
    class: Vec<String>,
    member: Member,
}

impl Wanted {
    /// `None` for what a view does not place: a local, a parameter, a member
    /// of a local or anonymous class, or a second top-level class of the file.
    pub(crate) fn of(found: &Found<'_>) -> Option<Self> {
        let path = path_to(&found.file.tree, found.name.start);
        let at = path.iter().position(|node| std::ptr::eq(*node, found.node))?;
        let above = &path[..at];
        let owns = |node: &Syn| {
            node.kind == "program"
                || node.kind.ends_with("_body")
                || node.kind == "enum_body_declarations"
                || matches!(
                    node.kind.as_str(),
                    "field_declaration" | "constant_declaration"
                )
                || is_type_declaration(node)
        };
        if !above.iter().all(|node| owns(node)) {
            return None;
        }
        let mut class = path[..=at]
            .iter()
            .filter(|node| is_type_declaration(node))
            .map(|node| Some(node.child("name")?.text.clone()))
            .collect::<Option<Vec<_>>>()?;
        let file_name = Path::new(found.file.uri.path()).file_stem()?.to_str()?;
        if class.first().map(String::as_str) != Some(file_name) {
            return None;
        }
        class.remove(0);

        let name = found.name.text.clone();
        let method = |name: String, declaration: &Syn| {
            Some(Member::Method {
                name,
                parameters: parameter_types(declaration)?,
            })
        };
        let member = match found.node.kind.as_str() {
            _ if is_type_declaration(found.node) => Member::Class,
            "variable_declarator"
            | "field_declaration"
            | "constant_declaration"
            | "enum_constant" => Member::Field(name),
            "method_declaration" => method(name, found.node)?,
            "constructor_declaration" => method("<init>".to_owned(), found.node)?,
            // Its parameters are the record's components.
            "compact_constructor_declaration" => method(
                "<init>".to_owned(),
                above
                    .iter()
                    .rev()
                    .find(|node| node.kind == "record_declaration")?,
            )?,
            "annotation_type_element_declaration" => Member::Method {
                name,
                parameters: Vec::new(),
            },
            _ => return None,
        };
        Some(Self { class, member })
    }

    /// The only constructor of the class this declares, among `places`: a
    /// call of the class name (`Text(0, 1)` in Kotlin) goes there, as the
    /// Kotlin LSP answers. `None` where the class has no constructor or more
    /// than one, and where this is not a class.
    pub(crate) fn sole_constructor<'a>(&self, places: &'a [Place]) -> Option<&'a Place> {
        if self.member != Member::Class {
            return None;
        }
        let mut constructors = places.iter().filter(|place| {
            place.class == self.class
                && matches!(&place.member, Member::Method { name, .. } if name == "<init>")
        });
        let only = constructors.next()?;
        constructors.next().is_none().then_some(only)
    }

    /// The place of this declaration among `places`.
    pub(crate) fn place<'a>(&self, places: &'a [Place]) -> Option<&'a Place> {
        places
            .iter()
            .filter(|place| place.class == self.class)
            .find(|place| match (&self.member, &place.member) {
                (
                    Member::Method { name, parameters },
                    Member::Method {
                        name: placed,
                        parameters: types,
                    },
                ) => {
                    name == placed
                        && parameters.len() == types.len()
                        && parameters
                            .iter()
                            .zip(types)
                            .all(|(written, typed)| *written == bare(typed))
                }
                (wanted, placed) => wanted == placed,
            })
    }
}

/// The [`bare`] type of each parameter of a method, a constructor or a
/// record header.
fn parameter_types(declaration: &Syn) -> Option<Vec<String>> {
    let parameters = declaration.child("parameters")?;
    let mut types = Vec::new();
    for parameter in &parameters.children {
        let written = match parameter.kind.as_str() {
            "formal_parameter" => {
                let dimensions = parameter.child("dimensions");
                let dimensions = dimensions.map_or("", |written| written.text.as_str());
                format!("{}{dimensions}", parameter.child("type")?.text)
            }
            "spread_parameter" => {
                let declared = parameter.children.iter().find(|child| {
                    !matches!(
                        child.kind.as_str(),
                        "modifiers" | "..." | "variable_declarator"
                    )
                })?;
                format!("{}...", declared.text)
            }
            _ => continue,
        };
        types.push(bare(&written));
    }
    Some(types)
}

/// A written type without package, outer classes, type arguments,
/// annotations and spaces: `a.@b.C Map.Entry<K, V>[]` is `Entry[]`.
fn bare(written: &str) -> String {
    let mut text = String::new();
    let mut depth = 0_usize;
    let mut characters = written.chars().peekable();
    let in_name = |c: &char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.');
    while let Some(character) = characters.next() {
        match character {
            '@' => {
                while characters.next_if(in_name).is_some() {}
                while characters.next_if(|c| c.is_whitespace()).is_some() {}
                if characters.next_if_eq(&'(').is_some() {
                    let mut open = 1;
                    for character in characters.by_ref() {
                        open += i32::from(character == '(') - i32::from(character == ')');
                        if open == 0 {
                            break;
                        }
                    }
                }
            }
            '<' => depth += 1,
            '>' => depth = depth.saturating_sub(1),
            _ if depth > 0 || character.is_whitespace() => {}
            _ => text.push(character),
        }
    }
    let suffix = [text.find('['), text.find("...")];
    let end = suffix.into_iter().flatten().min().unwrap_or(text.len());
    let start = text[..end].rfind('.').map_or(0, |dot| dot + 1);
    text[start..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_type_is_compared_without_what_only_one_side_writes() {
        for (written, plain) in [
            ("int", "int"),
            ("java.lang.String...", "String..."),
            (
                "java.util.Map<java.lang.String,java.util.List<T>>[]",
                "Map[]",
            ),
            ("a.Outer<T>.Inner", "Inner"),
            ("java.lang.@p.Ann(value = \"x\") String", "String"),
            ("String @A []", "String[]"),
        ] {
            assert_eq!(bare(written), plain, "{written}");
        }
    }

    fn place(class: &[&str], member: Member) -> Place {
        Place {
            class: class.iter().map(|name| (*name).to_owned()).collect(),
            member,
            line: 0,
            column: 0,
        }
    }

    fn constructor(parameters: &[&str]) -> Member {
        Member::Method {
            name: "<init>".to_owned(),
            parameters: parameters.iter().map(|name| (*name).to_owned()).collect(),
        }
    }

    #[test]
    fn a_class_call_goes_to_its_only_constructor() {
        let wanted = Wanted {
            class: Vec::new(),
            member: Member::Class,
        };
        let one = [
            place(&[], Member::Class),
            place(&[], constructor(&["int"])),
            place(&["Inner"], constructor(&[])),
        ];
        let found = wanted.sole_constructor(&one).expect("one constructor");
        assert_eq!(found.member, constructor(&["int"]));
        let two = [place(&[], constructor(&[])), place(&[], constructor(&["int"]))];
        assert!(wanted.sole_constructor(&two).is_none());
        let none = [place(&[], Member::Class), place(&[], Member::Field("X".to_owned()))];
        assert!(wanted.sole_constructor(&none).is_none());
    }

    #[test]
    fn only_a_class_name_has_a_sole_constructor() {
        let wanted = Wanted {
            class: Vec::new(),
            member: Member::Method {
                name: "run".to_owned(),
                parameters: Vec::new(),
            },
        };
        assert!(wanted.sole_constructor(&[place(&[], constructor(&[]))]).is_none());
    }
}
