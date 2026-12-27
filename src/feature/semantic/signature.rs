//! How a declaration is written for hover and completion: its signature, its qualified name and its constant value.

use super::*;

impl Snapshot {
    /// The package a segment of an import's name names, dotted up to that
    /// segment, where the package is there: jdtls shows a package by its
    /// name (`javax` in `import javax.xml.bind.Binder`), and nothing for
    /// one the project does not have.
    pub fn package_at(&self, uri: &Url, at: Position) -> Option<String> {
        let file = self.file(uri)?;
        let name = identifier_at(&file.tree, at)?;
        let path = path_to(&file.tree, name.start);
        let import = path
            .iter()
            .position(|node| node.kind == "import_declaration")?;
        let dotted = path[import..]
            .iter()
            .find(|node| node.kind == "scoped_identifier" || node.kind == "identifier")?;
        let prefix = file.text_between(dotted.start, name.end);
        let package: String = prefix
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        // The last segment of a single-type import is the type.
        if name.end == dotted.end && path[import].first("asterisk").is_none() {
            return None;
        }
        self.package_exists(&package).then_some(package)
    }

    /// Whether the project's dependencies are still being resolved: what no
    /// library has is then not what there is none of.
    pub fn libraries_resolving(&self) -> bool {
        self.libraries
            .as_ref()
            .is_some_and(|libraries| libraries.is_resolving())
    }

    /// Whether a file of the workspace or of a library is in `package` or
    /// below it.
    pub fn package_exists(&self, package: &str) -> bool {
        self.workspace_has_package(package)
            || self
                .libraries
                .as_ref()
                .is_some_and(|libraries| libraries.has_package(package))
    }

    /// Whether a file of the workspace is in `package` or below it.
    pub fn workspace_has_package(&self, package: &str) -> bool {
        let below = format!("{package}.");
        self.files.iter().any(|candidate| {
            !candidate.library
                && package_of(self, candidate)
                    .is_some_and(|declared| declared == package || declared.starts_with(&below))
        })
    }
}

/// The most characters of Javadoc jdtls turns into a completion item's
/// documentation before its 750 ms limit gives up on it.
pub(super) const JDTLS_DOCUMENTATION_LIMIT: usize = 65_536;

/// The Java level from which JDT's Javadoc parser reads `{@snippet}` as a
/// tag; below it the snippet is text.
pub const SNIPPET_LEVEL: u32 = 18;

/// The Java level that has sealed types.
pub(super) const SEALED_LEVEL: u32 = 17;

/// Whether a type declaration has the `sealed` modifier.
pub(super) fn is_sealed(declaration: &Syn) -> bool {
    declaration.first("modifiers").is_some_and(|modifiers| {
        modifiers
            .text
            .split_whitespace()
            .any(|word| word == "sealed")
    })
}

/// How a generic type is shown where it is used rather than declared: with
/// the arguments written there (`java.util.Map<String, String>`), or none
/// where it is used raw. `None` where the declaration's own form stands: at
/// the declaration, and where the name is not a type (`Outer.make()`).
pub(super) fn type_arguments_at_use(
    file: &FileView,
    at: Position,
    found: &Found<'_>,
) -> Option<String> {
    let name = identifier_at(&file.tree, at)?;
    if file.uri == found.file.uri && name.start == found.name.start {
        return None;
    }
    if name.kind != "type_identifier" {
        return None;
    }
    let path = path_to(&file.tree, name.start);
    let mut at_name = path
        .iter()
        .rposition(|node| node.start == name.start && node.kind == name.kind)?;
    // `Outer.Inner<T>`: the arguments belong to the whole dotted name.
    while at_name > 0 && path[at_name - 1].kind == "scoped_type_identifier" {
        if path[at_name - 1]
            .children
            .last()
            .is_none_or(|last| last.start != path[at_name].start)
        {
            return None;
        }
        at_name -= 1;
    }
    let parent = at_name.checked_sub(1).map(|index| path[index]);
    match parent {
        Some(generic) if generic.kind == "generic_type" => {
            let arguments = generic
                .child("type_arguments")
                .or_else(|| generic.first("type_arguments"))?;
            // jdtls names each argument by its simple name (`AttributeRange`
            // of `Range.AttributeRange`); a diamond has none to name.
            let named: Vec<String> = arguments
                .children
                .iter()
                .filter(|child| !matches!(child.kind.as_str(), "<" | ">" | "," | "comment"))
                .map(|child| type_of_node(child).written())
                .collect();
            if named.is_empty() {
                return Some(type_arguments_text(&arguments.text));
            }
            Some(format!("<{}>", named.join(", ")))
        }
        _ => Some(String::new()),
    }
}

/// `<String,List<String>>` as jdtls prints it: `<String, List<String>>`.
pub(super) fn type_arguments_text(written: &str) -> String {
    let collapsed = collapse_whitespace(written);
    let mut text = String::new();
    for piece in collapsed.split(',') {
        if !text.is_empty() {
            text.push_str(", ");
        }
        text.push_str(piece.trim());
    }
    text.replace("< ", "<").replace(" >", ">")
}

/// How a declaration reads on hover, as jdtls words it.
impl Snapshot {
    pub fn signature_of(&self, found: &Found<'_>) -> Option<String> {
        let node = found.node;
        match node.kind.as_str() {
            "method_declaration" | "annotation_type_element_declaration" => {
                Some(self.method_signature(found, None))
            }
            "constructor_declaration" | "compact_constructor_declaration" => {
                let language = features(found.file.language);
                let parameters: Vec<String> = parameters(node, &Bindings::new())
                    .iter()
                    .map(|parameter| {
                        format!("{}{}", parameter.annotations, language.parameter(parameter))
                    })
                    .collect();
                // jdtls names a constructor after its class, qualified:
                // `com.demo.Point.Point(int x)`.
                let owner = self
                    .java_owner(found)
                    .map(|owner| format!("{owner}."))
                    .unwrap_or_default();
                // jdtls lists what a constructor throws, as for a method.
                let thrown = node
                    .first("throws")
                    .filter(|_| features(found.file.language).lists_constructor_exceptions())
                    .map(|throws| {
                        format!(
                            " {}",
                            throws.text.split_whitespace().collect::<Vec<_>>().join(" ")
                        )
                    })
                    .unwrap_or_default();
                Some(format!(
                    "{owner}{}({}){thrown}",
                    found.name.text,
                    parameters.join(", ")
                ))
            }
            "class_declaration"
            | "record_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "annotation_type_declaration" => {
                let parameters = type_parameters_of(node);
                let written = if parameters.is_empty() {
                    String::new()
                } else {
                    format!("<{}>", parameters.join(", "))
                };
                Some(format!("{}{written}", found.name.text))
            }
            "enum_constant" => Some(found.name.text.clone()),
            // jdtls shows a type parameter with its bounds: `T extends Node`.
            "type_parameter" => Some(
                if features(found.file.language).shows_type_parameter_bounds() {
                    collapse_whitespace(&node.text)
                } else {
                    found.name.text.clone()
                },
            ),
            "field_declaration" | "constant_declaration" => self.field_signature(found, node),
            // A field's own name: the declaration it is a declarator of.
            "variable_declarator"
                if let Some(field) = path_to(&found.file.tree, node.start)
                    .into_iter()
                    .rev()
                    .find(|around| {
                        around
                            .children
                            .iter()
                            .any(|child| std::ptr::eq(child, node))
                    })
                    .filter(|around| {
                        matches!(
                            around.kind.as_str(),
                            "field_declaration" | "constant_declaration"
                        )
                    }) =>
            {
                let field = Found {
                    file: found.file,
                    node: field,
                    name: found.name,
                    bindings: found.bindings.clone(),
                };
                self.field_signature(&field, field.node)
            }
            // A local or a parameter is shown with the method it is in.
            _ => {
                let written = self.type_of_declaration(found)?.written();
                let owner = self.owning_method(found)?;
                Some(format!("{written} {} - {owner}", found.name.text))
            }
        }
    }

    /// A field as jdtls shows it: its type and name, and the value of a
    /// constant.
    pub(super) fn field_signature(&self, found: &Found<'_>, node: &Syn) -> Option<String> {
        let written = self.type_of_declaration(found)?.written();
        let value = assigned_value(node, &found.name.text);
        let is_constant = is_compile_time_constant(node, &found.name.text, &written);
        match value.filter(|_| is_constant) {
            Some(value) => Some(format!(
                "{written} {} = {}",
                found.name.text,
                match found.file.library {
                    true => decimal_integer(value, &written)
                        .unwrap_or_else(|| decoded_unicode_escapes(value)),
                    false => decoded_unicode_escapes(value),
                }
            )),
            None => Some(format!("{written} {}", found.name.text)),
        }
    }

    /// `arguments`: what a call binds the method's own type parameters
    /// to, shown in their place as jdtls does where the method is called:
    /// `<String> List<String> java.util.Collections.singletonList(String o)`.
    pub(super) fn method_signature(
        &self,
        found: &Found<'_>,
        arguments: Option<&Bindings>,
    ) -> String {
        let node = found.node;
        // jdtls qualifies a Java method with the type that declares it:
        // `int com.demo.Main.sum(int a, int b)`.
        let name = match self.java_owner(found) {
            Some(owner) => format!("{owner}.{}", found.name.text),
            None => found.name.text.clone(),
        };
        // Called on a `Map<String, String>`, a method is shown with `String`
        // for `K`: and with `Object` for what a `?` stands for.
        let bindings: Bindings = found
            .bindings
            .iter()
            .map(|(name, bound)| {
                let any = bound.name == "?" && bound.wildcard.is_none();
                (
                    name.clone(),
                    if any {
                        Type::named("Object")
                    } else {
                        bound.clone()
                    },
                )
            })
            .collect();
        let (bindings, type_parameters) = match arguments {
            Some(arguments) => {
                let mut bindings = bindings;
                bindings.extend(
                    arguments
                        .iter()
                        .map(|(name, bound)| (name.clone(), bound.clone())),
                );
                let written = type_parameter_names(node)
                    .iter()
                    .filter_map(|name| arguments.get(name))
                    .map(Type::written)
                    .collect();
                (bindings, written)
            }
            None => (bindings, type_parameters_of(node)),
        };
        let shape = MethodShape {
            name,
            type_parameters,
            returns: node
                .child("type")
                .map(|written| substituted(type_of_node(written), &bindings).written()),
            parameters: parameters(node, &bindings),
            thrown: node
                .first("throws")
                .map(|throws| throws.text.split_whitespace().collect::<Vec<_>>().join(" ")),
        };
        features(found.file.language).method_signature(&shape)
    }

    /// The type declaring a Java member, qualified (`com.demo.Outer.Inner`);
    /// `None` for Kotlin, whose hover does not qualify.
    pub(super) fn java_owner(&self, found: &Found<'_>) -> Option<String> {
        if !features(found.file.language).qualifies_hover_names() {
            return None;
        }
        let owner = path_to(&found.file.tree, found.node.start)
            .into_iter()
            .rev()
            .filter(|node| node.start != found.node.start || node.kind != found.node.kind)
            .find(|node| is_type_declaration(node))?;
        Some(self.qualified_type_name(found.file, owner))
    }

    /// A type declaration's name with its package and the types it is
    /// nested in: `com.demo.Outer.Inner`.
    pub fn qualified_type_name(&self, file: &FileView, declaration: &Syn) -> String {
        // A type Lombok generates starts where the class holding it does.
        let enclosing: Vec<&Syn> = if declaration.is_generated() {
            indices_to(&file.tree, declaration)
                .map(|path| {
                    let mut node: &Syn = &file.tree;
                    let mut above = Vec::new();
                    for index in path {
                        above.push(node);
                        node = &node.children[index as usize];
                    }
                    above
                })
                .unwrap_or_default()
        } else {
            path_to(&file.tree, declaration.start)
                .into_iter()
                .filter(|node| node.start < declaration.start)
                .collect()
        };
        let mut names: Vec<String> = enclosing
            .into_iter()
            .filter(|node| is_type_declaration(node))
            .filter_map(|node| node.child("name").map(|name| name.text.clone()))
            .collect();
        if let Some(name) = declaration.child("name") {
            names.push(name.text.clone());
        }
        if let Some(package) = self.package(file) {
            names.insert(0, package);
        }
        names.join(".")
    }

    /// `com.demo.Main.sum(int, int)`: the method a local belongs to.
    pub(super) fn owning_method(&self, found: &Found<'_>) -> Option<String> {
        let path = path_to(&found.file.tree, found.name.start);
        let method = path.iter().rev().find(|node| {
            matches!(
                node.kind.as_str(),
                "method_declaration" | "constructor_declaration"
            )
        })?;
        let (owner, declaration) = enclosing_type(&found.file.tree, method.start)?;
        // Java names every type it is nested in; Kotlin only the innermost.
        let (package, owner) = if features(found.file.language).qualifies_hover_names() {
            (
                String::new(),
                self.qualified_type_name(found.file, declaration),
            )
        } else {
            (
                self.package(found.file)
                    .map(|package| format!("{package}."))
                    .unwrap_or_default(),
                owner,
            )
        };
        let types: Vec<String> = parameters_of(method)
            .iter()
            .map(|parameter| {
                let written = parameter
                    .child("type")
                    .map(type_of_node)
                    .unwrap_or_default();
                written.written()
            })
            .collect();
        Some(format!(
            "{package}{owner}.{}({})",
            method.child("name")?.text,
            types.join(", ")
        ))
    }
}

/// The parameters a declaration takes, each with its type as written
/// (the type parameters in `bindings` filled in) and its name. A record
/// takes its components.
pub fn parameters(declaration: &Syn, bindings: &Bindings) -> Vec<Parameter> {
    let source = if declaration.kind == "record_declaration" {
        components_of(declaration)
            .into_iter()
            .map(|(component, _)| component)
            .collect::<Vec<_>>()
    } else {
        parameters_of(declaration)
    };
    source
        .iter()
        .map(|parameter| {
            // A spread parameter writes its type by position, not under a
            // `type` field, after its modifiers.
            let written = match parameter.kind.as_str() {
                "spread_parameter" => spread_type_node(parameter),
                _ => parameter
                    .child("type")
                    .or_else(|| parameter.children.first()),
            };
            let written = written
                .map(type_of_node)
                .unwrap_or_default();
            let name = declared_name(parameter)
                .or_else(|| parameter.child("name"))
                .map(|name| name.text.clone())
                .unwrap_or_default();
            let annotations = parameter
                .first("modifiers")
                .map(|modifiers| {
                    modifiers
                        .children
                        .iter()
                        .filter(|modifier| modifier.kind.ends_with("annotation"))
                        .map(|annotation| format!("{} ", collapse_whitespace(&annotation.text)))
                        .collect()
                })
                .unwrap_or_default();
            Parameter {
                written: substituted(written, bindings).written(),
                name,
                spread: parameter.kind == "spread_parameter",
                annotations,
            }
        })
        .collect()
}

/// The erasure of the first bound of `declaration`'s type parameter
/// `name`: `Builder` of `B extends Builder<C, B>`; `None` for one
/// without a bound.
pub(super) fn erased_bound(declaration: &Syn, name: &str) -> Option<Type> {
    let parameter = declaration
        .child("type_parameters")?
        .all("type_parameter")
        .find(|parameter| {
            parameter
                .first("type_identifier")
                .is_some_and(|named| named.text == name)
        })?;
    erased_bound_of(parameter)
}

/// The erasure of the first bound a `type_parameter` node declares.
pub(super) fn erased_bound_of(parameter: &Syn) -> Option<Type> {
    let bound = parameter.first("type_bound")?;
    let first = bound
        .children
        .iter()
        .find(|child| child.kind != "extends" && child.kind != "&")?;
    let mut erased = type_of_node(first);
    erased.arguments.clear();
    Some(erased)
}

/// The names of the type parameters a declaration introduces.
pub(crate) fn type_parameter_names(declaration: &Syn) -> Vec<String> {
    declaration
        .child("type_parameters")
        .map(|parameters| {
            parameters
                .all("type_parameter")
                .filter_map(|parameter| parameter.first("type_identifier"))
                .map(|name| name.text.clone())
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn type_parameters_of(declaration: &Syn) -> Vec<String> {
    declaration
        .child("type_parameters")
        .map(|parameters| {
            parameters
                .all("type_parameter")
                .map(written_type_parameter)
                .collect()
        })
        .unwrap_or_default()
}

/// A type parameter as jdtls shows it: its bounds by their simple names
/// (`T extends Node` of `T extends org.jsoup.nodes.Node`). A parameter whose
/// bounds name nothing by a dotted name stays as written.
pub(super) fn written_type_parameter(parameter: &Syn) -> String {
    let as_written = || parameter.text.clone();
    if !parameter.text.contains('.') {
        return as_written();
    }
    let (Some(name), Some(bound)) = (
        parameter
            .children
            .iter()
            .find(|child| matches!(child.kind.as_str(), "identifier" | "type_identifier")),
        parameter.first("type_bound"),
    ) else {
        return as_written();
    };
    let bounds: Vec<String> = bound
        .children
        .iter()
        .filter(|child| !matches!(child.kind.as_str(), "extends" | "&" | "comment"))
        .map(|child| type_of_node(child).written())
        .collect();
    if bounds.is_empty() {
        return as_written();
    }
    format!("{} extends {}", name.text, bounds.join(" & "))
}

/// Whether a field is a constant whose value jdtls shows on hover: final
/// (an interface's fields are), of a primitive type or `String`, and set to
/// an expression of literals and names — no call, no `new`.
pub(super) fn is_compile_time_constant(declaration: &Syn, name: &str, written: &str) -> bool {
    let is_final = declaration.kind == "constant_declaration"
        || declaration.first("modifiers").is_some_and(|modifiers| {
            modifiers
                .children
                .iter()
                .any(|modifier| modifier.kind == "final")
        });
    let constant_type = matches!(
        written,
        "boolean" | "byte" | "char" | "short" | "int" | "long" | "float" | "double" | "String"
    );
    let Some(value) = declaration
        .all("variable_declarator")
        .find(|declarator| {
            declarator
                .child("name")
                .is_some_and(|named| named.text == name)
        })
        .and_then(|declarator| declarator.child("value"))
    else {
        return false;
    };
    let computed = value.walk().into_iter().any(|node| {
        matches!(
            node.kind.as_str(),
            "method_invocation"
                | "object_creation_expression"
                | "array_creation_expression"
                | "array_initializer"
                | "lambda_expression"
                | "method_reference"
                | "assignment_expression"
                | "update_expression"
                | "instanceof_expression"
                | "switch_expression"
        )
    });
    is_final && constant_type && !computed
}

/// An integer constant of a library as its class file gives it, in decimal:
/// jdtls reads a library's constant from the compiled field, so `0x00000100`
/// is `256`. `None` for anything but one integer literal of `int`, `long`,
/// `short` or `byte`.
pub(super) fn decimal_integer(value: &str, written: &str) -> Option<String> {
    let bits = match written {
        "int" => 32,
        "long" => 64,
        "short" => 16,
        "byte" => 8,
        _ => return None,
    };
    let value = value.trim();
    let (negative, digits) = match value.strip_prefix('-') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, value),
    };
    let digits = digits.trim_end_matches(['l', 'L']).replace('_', "");
    let lower = digits.to_ascii_lowercase();
    let magnitude = if let Some(hex) = lower.strip_prefix("0x") {
        u64::from_str_radix(hex, 16).ok()?
    } else if let Some(binary) = lower.strip_prefix("0b") {
        u64::from_str_radix(binary, 2).ok()?
    } else if lower.len() > 1 && lower.starts_with('0') {
        u64::from_str_radix(&lower[1..], 8).ok()?
    } else {
        lower.parse::<u64>().ok()?
    };
    // A hexadecimal, octal or binary literal fills the type's width and
    // wraps to a negative number.
    let wrapped = match bits {
        64 => magnitude as i64,
        32 => magnitude as u32 as i32 as i64,
        _ => return None,
    };
    let signed = if negative {
        wrapped.wrapping_neg()
    } else {
        wrapped
    };
    Some(signed.to_string())
}

/// A constant's value with its `\uXXXX` escapes read, as jdtls shows it:
/// Java reads them before anything else (JLS 3.3), so `'\uFFFD'` is the
/// character itself. A backslash an odd number of backslashes before is
/// itself escaped, and an escape of half a surrogate pair is left written.
pub(super) fn decoded_unicode_escapes(value: &str) -> String {
    if !value.contains("\\u") {
        return value.to_owned();
    }
    let characters: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    let mut index = 0;
    let mut backslashes = 0;
    // The code unit of an escape at `at` (a `\`), and where it ends.
    let escape = |at: usize| -> Option<(u32, usize)> {
        let mut cursor = at + 1;
        while characters.get(cursor) == Some(&'u') {
            cursor += 1;
        }
        let digits: String = characters.get(cursor..cursor + 4)?.iter().collect();
        if cursor == at + 1 || !digits.chars().all(|digit| digit.is_ascii_hexdigit()) {
            return None;
        }
        Some((u32::from_str_radix(&digits, 16).ok()?, cursor + 4))
    };
    while index < characters.len() {
        let character = characters[index];
        if character == '\\'
            && backslashes % 2 == 0
            && let Some((unit, end)) = escape(index)
        {
            let (decoded, end) = match unit {
                0xD800..=0xDBFF => match characters.get(end) == Some(&'\\') {
                    true => match escape(end) {
                        Some((low @ 0xDC00..=0xDFFF, after)) => (
                            char::from_u32(0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00)),
                            after,
                        ),
                        _ => (None, end),
                    },
                    false => (None, end),
                },
                _ => (char::from_u32(unit), end),
            };
            if let Some(decoded) = decoded {
                out.push(decoded);
                index = end;
                backslashes = 0;
                continue;
            }
        }
        backslashes = if character == '\\' {
            backslashes + 1
        } else {
            0
        };
        out.push(character);
        index += 1;
    }
    out
}

/// What a field declaration assigns `name`, as written.
pub(super) fn assigned_value<'a>(declaration: &'a Syn, name: &str) -> Option<&'a str> {
    declaration
        .all("variable_declarator")
        .find(|declarator| {
            declarator
                .child("name")
                .is_some_and(|named| named.text == name)
        })?
        .child("value")
        .map(|value| value.text.as_str())
}
