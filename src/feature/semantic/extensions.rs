//! Every extension a value of some type has: what completion offers after a
//! dot, found where `extension` and `extension_property` look one name up.

use super::*;

/// An extension function or property a receiver has.
pub struct ExtensionCandidate<'a> {
    /// The declaration (a `method_declaration` or a `field_declaration` of
    /// the lowered tree) and what its type parameters stand for here.
    pub found: Found<'a>,
    /// How near its receiver type is: the position of the receiver's class
    /// in the family of the value's type, or past all of them for a
    /// receiver that is a type parameter or `Any`.
    pub rank: usize,
    pub property: bool,
}

/// A type alias of a library: its type parameters and the type it stands
/// for as written (`["T"]`, `java.util.Comparator<T>`).
pub struct TypeAlias {
    pub parameters: Vec<String>,
    pub target: String,
}

impl Snapshot {
    /// The library type alias called `name` that the file at `from` sees
    /// (`Comparator` of the Kotlin stdlib in a file of `kotlin.collections`).
    pub fn type_alias(&self, name: &str, from: &FileView) -> Option<TypeAlias> {
        let declaring = self.libraries.as_ref()?.declaring_alias(name);
        if declaring.is_empty() {
            return None;
        }
        let packages = self.packages_seen(from, Some(name));
        declaring
            .into_iter()
            .filter(|candidate| packages.contains(&candidate.package))
            .find_map(|candidate| {
                let file = self.library_file(&candidate)?;
                file.text.lines().find_map(|line| alias_on(line, name))
            })
    }
    /// The type of `receiver` and what it extends. `Array` of a Kotlin file
    /// is the language's own, never `java.lang.reflect.Array`.
    pub fn builtin_family<'a>(&'a self, receiver: &Type, from: &'a FileView) -> Vec<Found<'a>> {
        self.of_type(receiver, from)
            .filter(|owner| receiver.name != "Array" || owner.file.language == from.language)
            .map(|owner| self.with_supertypes(&owner))
            .unwrap_or_default()
    }

    /// [`Self::builtin_family`] of a value written at `at`: where its type
    /// is a type parameter in scope there (`T` of `<T : Comparable<T>>`),
    /// the families of its bounds, whose members and extensions it has.
    pub fn family_at<'a>(
        &'a self,
        receiver: &Type,
        from: &'a FileView,
        at: Position,
    ) -> Vec<Found<'a>> {
        let family = self.builtin_family(receiver, from);
        if !family.is_empty() {
            return family;
        }
        self.members_holder(receiver, from, at)
            .filter(|holder| holder.node.kind == "type_parameter")
            .map(|variable| {
                self.with_supertypes(&variable)
                    .into_iter()
                    .skip(1)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The extensions of the types in `receiver`'s family (itself, then
    /// what it extends), of `Any` and of a type parameter, that the file
    /// at `from` sees, for a value written at `at`. Nothing is said of
    /// whether a member hides one.
    pub fn extension_candidates<'a>(
        &'a self,
        receiver: &Type,
        from: &'a FileView,
        at: Position,
    ) -> Vec<ExtensionCandidate<'a>> {
        if !features(from.language).has_top_level_functions() {
            return Vec::new();
        }
        let family = self.family_at(receiver, from, at);
        let mut names: Vec<String> = family
            .iter()
            .map(|member| member.name.text.clone())
            .collect();
        if names.is_empty() {
            names.push(receiver.name.clone());
        }
        let generic_rank = names.len();
        let packages = self.packages_seen(from, None);
        let mut files: Vec<&'a FileView> = vec![from];
        // The workspace's own files count whatever their package: the
        // Kotlin LSP lists an extension the file has not imported yet (the
        // import is added when it is picked), where a library's extensions
        // need the package seen.
        for file in self.every_file() {
            if file.library || file.language != from.language || file.uri == from.uri {
                continue;
            }
            files.push(file);
        }
        if let Some(libraries) = &self.libraries {
            let keys = names.iter().map(String::as_str).chain(["Any", "*"]);
            let mut wanted = Vec::new();
            for key in keys {
                for (_, candidates) in libraries.functions_starting(&extension_key(key, "")) {
                    for candidate in candidates {
                        if packages.contains(&candidate.package) && !wanted.contains(&candidate) {
                            wanted.push(candidate);
                        }
                    }
                }
            }
            // The files are read side by side: one of them (`_Arrays.kt`)
            // takes longer to parse than all the others together.
            std::thread::scope(|scope| {
                for candidate in &wanted {
                    scope.spawn(move || libraries.load(candidate));
                }
            });
            for candidate in wanted {
                if let Some(file) = self.library_file(&candidate)
                    && !files.iter().any(|known| known.uri == file.uri)
                {
                    files.push(file);
                }
            }
        }
        let mut found = Vec::new();
        for file in files {
            for declaration in &file.tree.children {
                let property = match declaration.kind.as_str() {
                    "method_declaration" => false,
                    "field_declaration" => true,
                    _ => continue,
                };
                let Some(written) = declaration.child("receiver").map(type_of_node) else {
                    continue;
                };
                let name = if property {
                    declaration
                        .all("variable_declarator")
                        .find_map(|declarator| declarator.child("name"))
                } else {
                    declaration.child("name")
                };
                let Some(name) = name else {
                    continue;
                };
                let simple = written
                    .name
                    .rsplit('.')
                    .next()
                    .unwrap_or(&written.name)
                    .to_owned();
                let introduced = type_parameter_names(declaration);
                let mut bindings = Bindings::new();
                let rank = if introduced.contains(&simple) {
                    bindings.insert(simple.clone(), receiver.clone());
                    generic_rank
                } else if simple == "Any" {
                    generic_rank
                } else if let Some(at) = family.iter().position(|member| member.name.text == simple)
                {
                    let declared = type_parameter_names(family[at].node);
                    let mut fits = true;
                    for (index, argument) in written.arguments.iter().enumerate() {
                        if argument.name == "*" || argument.name == "?" {
                            continue;
                        }
                        let actual = declared
                            .get(index)
                            .and_then(|parameter| family[at].bindings.get(parameter));
                        if introduced.contains(&argument.name) {
                            if let Some(actual) = actual {
                                bindings.insert(argument.name.clone(), actual.clone());
                            }
                        } else if actual.is_some_and(|actual| {
                            actual.name != argument.name && actual.name != "*"
                        }) {
                            fits = false;
                        }
                    }
                    if !fits {
                        continue;
                    }
                    at
                } else if family.is_empty() && simple == receiver.name {
                    // The builtin's own type parameters: by position.
                    for (argument, actual) in written.arguments.iter().zip(&receiver.arguments) {
                        if introduced.contains(&argument.name) {
                            bindings.insert(argument.name.clone(), actual.clone());
                        }
                    }
                    0
                } else {
                    continue;
                };
                found.push(ExtensionCandidate {
                    found: Found {
                        file,
                        node: declaration,
                        name,
                        bindings,
                    },
                    rank,
                    property,
                });
            }
        }
        found
    }
}

/// The alias `name` declared on `line`
/// (`public actual typealias Comparator<T> = java.util.Comparator<T>`).
fn alias_on(line: &str, name: &str) -> Option<TypeAlias> {
    if line.starts_with(char::is_whitespace) {
        return None;
    }
    let (_, declared) = line.split_once("typealias ")?;
    let (head, target) = declared.split_once('=')?;
    let head = head.trim();
    let (written_name, parameters) = match head.split_once('<') {
        Some((written_name, parameters)) => (
            written_name.trim(),
            parameters
                .trim_end_matches('>')
                .split(',')
                .map(|parameter| {
                    let parameter = parameter.trim();
                    let parameter = parameter
                        .strip_prefix("in ")
                        .or_else(|| parameter.strip_prefix("out "))
                        .unwrap_or(parameter);
                    parameter
                        .split(':')
                        .next()
                        .unwrap_or(parameter)
                        .trim()
                        .to_owned()
                })
                .collect(),
        ),
        None => (head, Vec::new()),
    };
    (written_name == name).then(|| TypeAlias {
        parameters,
        target: target.trim().to_owned(),
    })
}
