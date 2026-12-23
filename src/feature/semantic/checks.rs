//! What the Eclipse compiler (jdtls) reports of a Java file beyond its
//! syntax, said as it says it: the checks the semantic layer can make
//! without a type checker of its own.
//!
//! A check speaks only where it is sure. Where a type it would have to look
//! into is not known (a library without sources), or the answer would need
//! rules it does not have (generics, overload ranking), it says nothing:
//! jdtls will, and a wrong error is worse than a missing one.

use std::collections::HashMap;

use super::{
    Bindings, FileView, Found, Snapshot, is_anonymous_class, is_type_declaration, parameters,
    parameters_of, path_to,
};
use crate::language::Language;
use crate::parser::{Finding, Syn};

/// Methods every class has from `Object`: the class's supertypes are not
/// all the overloads a call of one of these may pick.
const OBJECT_METHODS: &[&str] = &[
    "clone",
    "equals",
    "finalize",
    "getClass",
    "hashCode",
    "notify",
    "notifyAll",
    "toString",
    "wait",
];

/// [`OBJECT_METHODS`], for the other checks.
pub(super) const OBJECT_METHOD_NAMES: &[&str] = OBJECT_METHODS;

/// The methods a class can call without a receiver, by name.
pub(super) type Methods<'a> = HashMap<String, Vec<Found<'a>>>;

/// How many types of a class hierarchy are followed to check that all of
/// it is known: the JDK's collections have a dozen and more.
const HIERARCHY_DEPTH: usize = 64;

impl Snapshot {
    /// The calls of a Java file that no method of their name can take:
    /// `parse(test)` where the class declares only `parse(String, Parser)`.
    pub fn inapplicable_calls(&self, file: &FileView) -> Vec<Finding> {
        if file.language != Language::Java {
            return Vec::new();
        }
        // A file calls hundreds of methods from a handful of classes: each
        // class's hierarchy is checked, and its methods listed, once.
        let mut callers: HashMap<usize, Option<Methods<'_>>> = HashMap::new();
        // Calls on a value are checked only against Kotlin classes: no
        // call is typed in a workspace without Kotlin sources.
        let has_kotlin = self
            .every_file()
            .any(|other| other.language == Language::Kotlin && !other.library);
        file.tree
            .walk()
            .into_iter()
            .filter(|node| node.kind == "method_invocation")
            .filter_map(|call| {
                let name = call.child("name")?;
                if let Some(object) = call
                    .child("object")
                    .filter(|object| !matches!(object.kind.as_str(), "this" | "super"))
                {
                    if !has_kotlin {
                        return None;
                    }
                    // A call on a value of a Kotlin class: Java sees the
                    // class's functions as methods, each with the one
                    // signature it compiles to.
                    let receiver = self.type_of_expression(object, file)?;
                    let class = self.of_type(&receiver, file)?;
                    if class.file.language != Language::Kotlin
                        || class.file.library
                        || class.node.kind != "class_declaration"
                    {
                        return None;
                    }
                    let methods = callers
                        .entry(std::ptr::from_ref(class.node) as usize)
                        .or_insert_with(|| self.methods_of_caller(class.node, class.file))
                        .as_ref()?;
                    return self.not_applicable(call, methods.get(&name.text)?, file);
                }
                let innermost = path_to(&file.tree, name.start)
                    .into_iter()
                    .rev()
                    .find(|node| is_type_declaration(node) || is_anonymous_class(node))?;
                let methods = callers
                    .entry(std::ptr::from_ref(innermost) as usize)
                    .or_insert_with(|| self.methods_of_caller(innermost, file))
                    .as_ref()?;
                self.inapplicable(call, methods.get(&name.text)?, file)
            })
            .collect()
    }

    /// The methods a class and the classes above it declare, by name, for
    /// a class whose whole hierarchy is known. Inside an anonymous class a
    /// name may be the enclosing class's: not followed.
    pub(super) fn methods_of_caller<'a>(
        &'a self,
        class: &'a Syn,
        file: &'a FileView,
    ) -> Option<Methods<'a>> {
        if !is_type_declaration(class) {
            return None;
        }
        let caller = self.declared(file, class)?;
        let mut hierarchy = Vec::new();
        if !self.hierarchy_known(&caller, &mut hierarchy) {
            return None;
        }
        let mut found = Vec::new();
        self.members_where(&caller, super::Wanted::Every, &mut found, &mut 0);
        let mut methods = Methods::new();
        for member in found {
            // A member list holds the methods of the classes nested in it
            // too: those are not the caller's to call. What Lombok
            // generates is always the type's own, and sits at its
            // annotation, where a builder's members sit in the class.
            let declared_by = declaring_body(member.file, member.name);
            if member.node.kind == "method_declaration"
                && (member.node.is_generated() || hierarchy.contains(&declared_by))
            {
                methods
                    .entry(member.name.text.clone())
                    .or_default()
                    .push(member);
            }
        }
        Some(methods)
    }

    /// A call without a receiver (or on `this`) of a method its class and
    /// the classes above it declare once (`candidates`, the methods of its
    /// name there), with a number of parameters the
    /// call does not pass.
    fn inapplicable(
        &self,
        call: &Syn,
        candidates: &[Found<'_>],
        file: &FileView,
    ) -> Option<Finding> {
        if call
            .child("object")
            .is_some_and(|object| object.kind != "this")
        {
            return None;
        }
        self.not_applicable(call, candidates, file)
    }

    /// A call of the one method of its name (`candidates`) with a number
    /// of arguments it does not take.
    fn not_applicable(
        &self,
        call: &Syn,
        candidates: &[Found<'_>],
        file: &FileView,
    ) -> Option<Finding> {
        let name = call.child("name")?;
        if OBJECT_METHODS.contains(&name.text.as_str()) {
            return None;
        }
        let passed = arguments_of(call.child("arguments")?);
        let [method] = candidates else {
            return None;
        };
        let declared = parameters_of(method.node);
        let takes_more = declared
            .last()
            .is_some_and(|parameter| parameter.kind == "spread_parameter");
        let fits = if takes_more {
            passed.len() + 1 >= declared.len()
        } else {
            passed.len() == declared.len()
        };
        let kotlin = method.file.language == Language::Kotlin;
        // Right in number: only a Kotlin function's types are compared.
        if method.node.child("type_parameters").is_some()
            || fits && (!kotlin || takes_more)
        {
            return None;
        }
        // A Kotlin default value or `@JvmOverloads` gives Java more than one
        // signature, a `vararg` or an extension another one.
        let overloaded = kotlin && method.node.text.contains("@JvmOverloads");
        if kotlin
            && (method.node.child("receiver").is_some()
                || declared.iter().any(|parameter| parameter.text.contains("vararg"))
                || !overloaded
                    && parameters_without_default(method.node) < declared.len())
        {
            return None;
        }
        // `@JvmOverloads` makes one Java method per count from the
        // parameters without a default up to all of them: a call with
        // another count is the error, and a call within is left to the
        // type checks of the other rules.
        if overloaded {
            let required = parameters_without_default(method.node);
            if (required..=declared.len()).contains(&passed.len()) {
                return None;
            }
        }
        let owner = self.type_name_for_message(method)?;
        let wanted: Vec<String> = parameters(method.node, &Bindings::new())
            .into_iter()
            .map(|parameter| {
                let written = if kotlin {
                    java_type_of_kotlin(&parameter.written)
                } else {
                    parameter.written
                };
                if parameter.spread {
                    format!("{written}...")
                } else {
                    written
                }
            })
            .collect();
        let given = passed
            .iter()
            .map(|argument| self.argument_type_for_message(argument, file))
            .collect::<Option<Vec<String>>>()?;
        if wanted
            .iter()
            .any(|written| written.contains('<') || written.is_empty())
        {
            return None;
        }
        if fits
            && !wanted
                .iter()
                .zip(&given)
                .any(|(wanted, given)| clearly_unfit(wanted, given))
        {
            return None;
        }
        Some(Finding {
            end: Some(name.end),
            at: name.start,
            message: format!(
                "The method {}({}) in the type {owner} is not applicable for the arguments ({})",
                name.text,
                wanted.join(", "),
                given.join(", ")
            ),
        })
    }

    /// Whether every type above `of` is one the sources declare: only
    /// then are the methods found by name all the methods there are.
    /// `hierarchy` gets `of` and every type above it.
    pub(super) fn hierarchy_known(&self, of: &Found<'_>, hierarchy: &mut Vec<usize>) -> bool {
        if hierarchy.len() > HIERARCHY_DEPTH {
            return false;
        }
        hierarchy.push(std::ptr::from_ref(of.node) as usize);
        let resolved = self.supertypes(of);
        // The JDK's sources are all there in a JDK: a type of it these
        // sources leave out is one no method call of the workspace needs.
        let jdk = of.file.library && crate::feature::inlay::jdk_module(&of.file.uri).is_some();
        (resolved.len() + self.missing_supertypes(of) == written_supertypes(of.node) || jdk)
            && resolved
                .iter()
                .all(|supertype| self.hierarchy_known(supertype, hierarchy))
    }

    /// The type declaring `member` as the compiler names it: `Outer.Inner`
    /// for a member type. `None` for a generic type, whose name the
    /// compiler writes with its parameters.
    pub(super) fn type_name_for_message(&self, member: &Found<'_>) -> Option<String> {
        let owner = self.owning_type(member)?;
        let path = path_to(&member.file.tree, owner.name.start);
        let names = path
            .iter()
            .filter(|node| is_type_declaration(node))
            .map(|node| {
                let generic = node.child("type_parameters").is_some();
                (!generic).then(|| node.child("name").map(|name| name.text.clone()))?
            })
            .collect::<Option<Vec<String>>>()?;
        Some(names.join("."))
    }

    /// The type of an argument as the compiler writes it in a message, for
    /// the expressions whose type the sources say for certain.
    pub(super) fn argument_type_for_message(
        &self,
        argument: &Syn,
        file: &FileView,
    ) -> Option<String> {
        let certain = matches!(
            argument.kind.as_str(),
            "identifier"
                | "this"
                | "field_access"
                | "object_creation_expression"
                | "cast_expression"
                | "string_literal"
                | "decimal_integer_literal"
                | "hex_integer_literal"
                | "binary_integer_literal"
                | "octal_integer_literal"
                | "decimal_floating_point_literal"
                | "character_literal"
                | "true"
                | "false"
        );
        if argument.kind == "null_literal" {
            return Some("null".to_owned());
        }
        if !certain {
            return None;
        }
        let given = self.type_of_expression(argument, file)?;
        let written = given.written();
        (!written.contains('<') && !written.is_empty()).then_some(written)
    }
}

/// The class (or anonymous class) whose body declares `name`.
fn declaring_body(file: &FileView, name: &Syn) -> usize {
    path_to(&file.tree, name.start)
        .into_iter()
        .rev()
        .find(|node| is_type_declaration(node) || is_anonymous_class(node))
        .map_or(0, |node| std::ptr::from_ref(node) as usize)
}

/// A Kotlin type as Java sees it: `Int` is `int`, `Int?` `Integer`,
/// `Any` `Object`; another type as written. A function type or one Java
/// writes otherwise is `""`, which no message is made of.
pub fn java_type_of_kotlin(written: &str) -> String {
    let written = written.trim();
    let (base, nullable) = match written.strip_suffix('?') {
        Some(base) => (base.trim(), true),
        None => (written, false),
    };
    let primitive = match base {
        "Int" => Some(("int", "Integer")),
        "Long" => Some(("long", "Long")),
        "Short" => Some(("short", "Short")),
        "Byte" => Some(("byte", "Byte")),
        "Double" => Some(("double", "Double")),
        "Float" => Some(("float", "Float")),
        "Boolean" => Some(("boolean", "Boolean")),
        "Char" => Some(("char", "Character")),
        _ => None,
    };
    if let Some((plain, boxed)) = primitive {
        return if nullable { boxed } else { plain }.to_owned();
    }
    match base {
        "Any" => "Object".to_owned(),
        "String" => "String".to_owned(),
        _ if base.contains("->") || base.contains('(') => String::new(),
        _ if base.starts_with(char::is_uppercase)
            && !base.contains('<')
            && !base.contains('.')
            && !base.starts_with("Array") =>
        {
            base.to_owned()
        }
        _ => String::new(),
    }
}

/// Whether a value of Java type `given` can never go where `wanted` is
/// taken: a `String` for a number, boolean or char, or the reverse.
fn clearly_unfit(wanted: &str, given: &str) -> bool {
    const SCALARS: &[&str] = &[
        "int", "long", "short", "byte", "double", "float", "boolean", "char", "Integer", "Long",
        "Short", "Byte", "Double", "Float", "Boolean", "Character",
    ];
    (given == "String" && SCALARS.contains(&wanted))
        || (wanted == "String" && SCALARS[..8].contains(&given))
}

/// The expressions an argument list passes.
pub(super) fn arguments_of(arguments: &Syn) -> Vec<&Syn> {
    arguments
        .children
        .iter()
        .filter(|child| {
            !matches!(child.kind.as_str(), "(" | ")" | ",") && !child.kind.ends_with("comment")
        })
        .collect()
}

/// How many supertypes a declaration writes, counted the way
/// [`Snapshot::supertypes`] resolves them.
fn written_supertypes(declaration: &Syn) -> usize {
    if declaration.kind == "object_creation_expression" {
        return usize::from(declaration.child("type").is_some());
    }
    declaration
        .children
        .iter()
        .filter(|child| {
            matches!(
                child.kind.as_str(),
                "superclass" | "super_interfaces" | "extends_interfaces" | "interface_type_list"
            )
        })
        // The types each list names, not the type arguments inside them.
        .flat_map(|list| {
            list.children.iter().flat_map(|child| {
                if child.kind == "type_list" {
                    child.children.iter().collect::<Vec<_>>()
                } else {
                    vec![child]
                }
            })
        })
        .filter(|named| {
            matches!(
                named.kind.as_str(),
                "type_identifier" | "generic_type" | "scoped_type_identifier"
            )
        })
        .count()
}

/// How many parameters of a Kotlin function have no default value: the
/// lowered tree keeps a default as `=` and its value after the parameter.
fn parameters_without_default(function: &Syn) -> usize {
    let Some(list) = function.child("parameters") else {
        return 0;
    };
    let mut required = 0;
    let mut pending = false;
    for child in &list.children {
        let is_parameter = matches!(child.kind.as_str(), "formal_parameter" | "spread_parameter");
        if is_parameter {
            required += 1;
            pending = true;
        } else if pending && child.text == "=" {
            required -= 1;
            pending = false;
        }
    }
    required
}

#[cfg(test)]
mod tests {
    use super::java_type_of_kotlin;

    #[test]
    fn a_kotlin_type_is_written_as_java_sees_it() {
        assert_eq!(java_type_of_kotlin("Double"), "double");
        assert_eq!(java_type_of_kotlin("Int?"), "Integer");
        assert_eq!(java_type_of_kotlin("Any"), "Object");
        assert_eq!(java_type_of_kotlin("Circle"), "Circle");
        assert_eq!(java_type_of_kotlin("List<String>"), "");
        assert_eq!(java_type_of_kotlin("(Int) -> Unit"), "");
    }
}
