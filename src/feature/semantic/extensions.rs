//! Every extension a value of some type has: what completion offers after a
//! dot, found where `extension` and `extension_property` look one name up.

use super::*;
use crate::parser::kotlin::SOURCE_RETENTION;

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
    /// Whether the file does not see the package of a library extension
    /// (it is not imported): the Kotlin LSP lists it after the others.
    pub unimported: bool,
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
    /// Failing that, the workspace alias of that name.
    pub fn type_alias(&self, name: &str, from: &FileView) -> Option<TypeAlias> {
        self.library_type_alias(name, from)
            .or_else(|| self.project_alias_target_named(from, name))
    }

    fn library_type_alias(&self, name: &str, from: &FileView) -> Option<TypeAlias> {
        let declaring = self.libraries.as_ref()?.declaring_alias(name);
        if declaring.is_empty() {
            return None;
        }
        let mut packages = self.packages_seen(from, Some(name));
        // An import of the name (`import java.util.Comparator`) hides the
        // alias of a default package (`kotlin.Comparator`).
        let explicit: Vec<String> = imports(from)
            .into_iter()
            .filter(|import| !import.wildcard && import.visible_name() == name)
            .map(|import| import.qualifier().to_owned())
            .collect();
        if !explicit.is_empty() {
            packages = explicit;
        }
        declaring
            .into_iter()
            .filter(|candidate| packages.contains(&candidate.package))
            .find_map(|candidate| {
                let file = self.library_file(&candidate)?;
                file.text.lines().find_map(|line| alias_on(line, name))
            })
    }
    /// What the workspace alias that `name` names in `from` stands for.
    fn project_alias_target_named(&self, from: &FileView, name: &str) -> Option<TypeAlias> {
        let found = self.project_alias_named(from, name)?;
        let line = found.file.text.lines().nth(found.name.start.line as usize)?;
        alias_on(line, name)
    }

    /// What the workspace alias written at `at` of the file `uri` stands for,
    /// where its declaration is on one line.
    pub fn project_alias_target(&self, uri: &Url, at: Position) -> Option<TypeAlias> {
        let found = self.project_alias_at(uri, at)?;
        let line = found.file.text.lines().nth(found.name.start.line as usize)?;
        alias_on(line, &found.name.text)
    }

    /// The `typealias` of a workspace Kotlin file that the identifier at `at`
    /// names: one the file declares, or one of its package or its imports.
    pub fn project_alias_at(&self, uri: &Url, at: Position) -> Option<Found<'_>> {
        let from = self.file(uri)?;
        if from.language != Language::Kotlin {
            return None;
        }
        let written = identifier_at(&from.tree, at)?;
        self.project_alias_named(from, written.text.as_str())
    }

    /// The `typealias` of a workspace Kotlin file that `name`, written in
    /// `from`, names: one the file declares, or one of its package or its
    /// imports.
    pub fn project_alias_named<'a>(&'a self, from: &'a FileView, name: &str) -> Option<Found<'a>> {
        let own = self.package(from).unwrap_or_default();
        let imported: Vec<Import> = imports(from)
            .into_iter()
            .filter(|import| !import.wildcard && import.visible_name() == name)
            .collect();
        self.every_file()
            .filter(|file| {
                !file.library && file.language == Language::Kotlin && file.text.contains("typealias")
            })
            .find_map(|file| {
                let package = self.package(file).unwrap_or_default();
                let seen = std::ptr::eq(file, from)
                    || (package == own && imported.is_empty())
                    || imported.iter().any(|import| import.qualifier() == package);
                if !seen {
                    return None;
                }
                file.tree.children.iter().find_map(|node| {
                    let identifier = node.first("identifier").filter(|_| node.kind == "type_alias")?;
                    (identifier.text == name).then(|| Found {
                        file,
                        node,
                        name: identifier,
                        bindings: Bindings::new(),
                    })
                })
            })
    }

    /// The `actual typealias` of a library `expect` type (`Appendable` of
    /// the Kotlin stdlib's common source set): the alias declaration, what
    /// it stands for as written, and its parameters. `None` for anything
    /// else.
    pub fn actual_alias_of<'a>(&'a self, expect: &Found<'a>) -> Option<(Found<'a>, TypeAlias)> {
        if !expect.file.library || !is_expected(expect.node) || !is_type_declaration(expect.node) {
            return None;
        }
        let package = self.package(expect.file)?;
        self.library_alias(&expect.name.text, |declaring| declaring == package)
    }

    /// The `typealias` called `name` of a library package that `accepts`.
    fn library_alias<'a>(
        &'a self,
        name: &str,
        accepts: impl Fn(&str) -> bool,
    ) -> Option<(Found<'a>, TypeAlias)> {
        let declaring = self.libraries.as_ref()?.declaring_alias(name);
        declaring
            .into_iter()
            .filter(|candidate| accepts(&candidate.package))
            .find_map(|candidate| {
                let file = self.library_file(&candidate)?;
                let alias = file.text.lines().find_map(|line| alias_on(line, name))?;
                // Where the grammar fails on an annotation with arguments
                // before the modifiers (`@SinceKotlin("1.1") public actual
                // typealias`), the name is an identifier after `typealias`.
                let (node, identifier) = file.tree.children.iter().find_map(|node| {
                    if node.kind == "type_alias" {
                        let identifier = node.first("identifier")?;
                        return (identifier.text == name).then_some((node, identifier));
                    }
                    let walked = node.walk();
                    let keyword = walked
                        .iter()
                        .position(|word| word.kind == "identifier" && word.text == "typealias")?;
                    let named = walked[keyword + 1..]
                        .iter()
                        .find(|word| word.kind == "identifier")
                        .filter(|word| word.text == name)?;
                    Some((node, *named))
                })?;
                let found = Found {
                    file,
                    node,
                    name: identifier,
                    bindings: Bindings::new(),
                };
                Some((found, alias))
            })
    }

    /// Where a go-to-definition on a type's name goes: to the library type
    /// alias the name stands for, else to `found`. A constructor call names
    /// its class.
    pub(super) fn through_alias<'a>(&'a self, uri: &Url, at: Position, found: Found<'a>) -> Found<'a> {
        let alias = self.file(uri).and_then(|from| {
            let written = identifier_at(&from.tree, at)?;
            let class = self.class_called(&found, &written.text)?;
            self.actual_alias_of(&class)
                .or_else(|| self.default_alias_of(&class, written, from))
        });
        alias.map_or(found, |(alias, _)| alias)
    }

    /// The type declaration `name` stands for where it means `found`:
    /// `found` itself, or the class of a constructor.
    fn class_called<'a>(&'a self, found: &Found<'a>, name: &str) -> Option<Found<'a>> {
        let node = if found.node.kind == "constructor_declaration" {
            path_to(&found.file.tree, found.node.start)
                .into_iter()
                .rev()
                .find(|node| is_type_declaration(node))?
        } else {
            found.node
        };
        self.declared(found.file, node)
            .filter(|class| is_type_declaration(class.node) && class.name.text == name)
    }

    /// The default-imported `typealias` that names `class` where the file
    /// sees it by no import of its own (`kotlin.collections.ArrayList` for
    /// `java.util.ArrayList`): where the sources hold no `expect` of it.
    fn default_alias_of<'a>(
        &'a self,
        class: &Found<'a>,
        written: &Syn,
        from: &'a FileView,
    ) -> Option<(Found<'a>, TypeAlias)> {
        let path = path_to(&from.tree, written.start);
        let qualified = parent_of(&path, written).is_some_and(|parent| {
            selects(parent, written)
                || parent.kind == "scoped_type_identifier"
                    && parent.children.last().is_some_and(|last| last.start == written.start)
        });
        if !class.file.library || qualified || self.type_is_in_scope(&written.text, from) {
            return None;
        }
        let packages = features(from.language).implicit_packages();
        let target = self.qualified_type_name(class.file, class.node);
        self.library_alias(&written.text, |declaring| packages.contains(&declaring))
            .filter(|(_, alias)| alias.target.split('<').next().map(str::trim) == Some(target.as_str()))
    }

    /// The header hover shows for an `actual` alias: its annotations
    /// without arguments, then `typealias Name = Target` with the target
    /// unqualified.
    pub fn actual_alias_header(&self, alias: &Found<'_>, declared: &TypeAlias) -> String {
        let line = alias.name.start.line as usize;
        let lines: Vec<&str> = alias.file.text.lines().collect();
        let mut annotations: Vec<String> = Vec::new();
        let mut before = line;
        while before > 0 && lines.get(before - 1).is_some_and(|above| above.trim_start().starts_with('@')) {
            before -= 1;
        }
        for written in lines.get(before..=line).unwrap_or_default() {
            for word in written.split_whitespace() {
                if let Some(name) = word.strip_prefix('@') {
                    let name = name.split('(').next().unwrap_or(name);
                    if !SOURCE_RETENTION.contains(&name) {
                        annotations.push(format!("@{name}"));
                    }
                }
                if word == "typealias" {
                    break;
                }
            }
        }
        let target = declared.target.rsplit('.').next().unwrap_or(&declared.target);
        let mut header = String::new();
        for annotation in annotations {
            header.push_str(&annotation);
            header.push('\n');
        }
        header.push_str(&format!("typealias {} = {target}", alias.name.text));
        header
    }

    /// The type an `expect` library type stands for on the JVM, where its
    /// `actual` is a type alias of a type that is not another `expect`
    /// (`java.lang.Appendable` for the `Appendable` of `kotlin.text`).
    pub fn actual_type_of<'a>(&'a self, expect: &Found<'a>, from: &'a FileView) -> Option<Found<'a>> {
        let (_, alias) = self.actual_alias_of(expect)?;
        // Only an alias that passes its parameters on in order: the
        // bindings of the declared type are set from the written ones.
        let passes_on = if alias.parameters.is_empty() {
            !alias.target.contains('<')
        } else {
            alias.target.ends_with(&format!("<{}>", alias.parameters.join(", ")))
        };
        if !passes_on {
            return None;
        }
        let target = alias.target.split('<').next()?.trim();
        let (package, simple) = target.rsplit_once('.')?;
        let actual = self.type_in_package(simple, Some(package), from.language); let actual = actual?;
        (!is_expected(actual.node)).then_some(actual)
    }

    /// The library files of `package` that declare the extension `name` of
    /// a `receiver`, each read and parsed once.
    pub fn library_extension_files(
        &self,
        receiver: &str,
        name: &str,
        package: &str,
    ) -> Vec<&FileView> {
        let Some(libraries) = &self.libraries else {
            return Vec::new();
        };
        let key = extension_key(receiver, name);
        libraries
            .functions_starting(&key)
            .into_iter()
            .filter(|(known, _)| *known == key)
            .flat_map(|(_, files)| files)
            .filter(|file| file.package == package)
            .filter_map(|file| self.library_file(&file))
            .collect()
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
        let family = self.family_of(receiver, from, at);
        let Some(declared) = receiver.also.as_deref() else {
            return family;
        };
        // A smart cast keeps the declared type: its family comes first, and
        // a type both families hold (`Any`) is listed once, at its last place.
        let mut both = self.family_of(declared, from, at);
        both.extend(family);
        let same = |a: &Found<'_>, b: &Found<'_>| {
            a.file.uri == b.file.uri
                && a.name.start == b.name.start
                && a.bindings.len() == b.bindings.len()
                && a.bindings
                    .iter()
                    .all(|(name, bound)| b.bindings.get(name).is_some_and(|other| other == bound))
        };
        let last: Vec<bool> = (0..both.len())
            .map(|index| !both[index + 1..].iter().any(|later| same(&both[index], later)))
            .collect();
        let mut index = 0;
        both.retain(|_| {
            index += 1;
            last[index - 1]
        });
        both
    }

    fn family_of<'a>(
        &'a self,
        receiver: &Type,
        from: &'a FileView,
        at: Position,
    ) -> Vec<Found<'a>> {
        let mut family = self.builtin_family(receiver, from);
        if !family.is_empty() {
            // An enum extends `Enum<Itself>` without saying so, and through
            // it `Comparable<Itself>`: what the extensions of those need.
            if let Some(name) = family
                .first()
                .filter(|owner| owner.node.kind == "enum_declaration")
                .map(|owner| owner.name.text.clone())
            {
                let mut written = Type::named("Enum");
                written.arguments.push(Type::named(&name));
                if let Some(base) = self.of_type(&written, from) {
                    for supertype in self.with_supertypes(&base) {
                        let known = family.iter().any(|found| {
                            found.file.uri == supertype.file.uri
                                && found.name.start == supertype.name.start
                        });
                        if !known {
                            family.push(supertype);
                        }
                    }
                }
            }
            return family;
        }
        self.members_holder(receiver, from, at)
            .filter(|holder| holder.node.kind == "type_parameter")
            .map(|variable| self.with_supertypes(&variable).into_iter().skip(1).collect())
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
        let origin = at;
        let family = self.family_at(receiver, from, at);
        let mut names: Vec<String> = family
            .iter()
            .map(|member| member.name.text.clone())
            .collect();
        if names.is_empty() {
            names.push(receiver.name.clone());
        }
        let generic_rank = names.len();
        // The Kotlin type a Java collection of the family is, beside the
        // read-only one: a Java `Iterable` is a `MutableIterable` too.
        let mutable_names: Vec<Option<&'static str>> = family
            .iter()
            .map(|member| {
                (member.file.language == Language::Java)
                    .then(|| package_of(self, member.file).unwrap_or_default())
                    .and_then(|package| crate::interop::kotlin_type_of_java_class(&package, &member.name.text))
            })
            .collect();
        names.extend(mutable_names.iter().flatten().map(|name| (*name).to_owned()));
        let packages = self.packages_seen(from, None);
        let mut files: Vec<&'a FileView> = vec![from];
        let mut unseen: Vec<&'a FileView> = Vec::new();
        // The workspace's own files count whatever their package: the
        // Kotlin LSP lists an extension the file has not imported yet (the
        // import is added when it is picked), where a library's extensions
        // need the package seen.
        for file in self.every_file() {
            if file.library
                || file.language != from.language
                || file.uri == from.uri
                || !sees_source_set(&from.uri, &file.uri)
            {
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
                        if !wanted.contains(&candidate) {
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
                    && !unseen.iter().any(|known| known.uri == file.uri)
                {
                    if packages.contains(&candidate.package) {
                        files.push(file);
                    } else {
                        unseen.push(file);
                    }
                }
            }
        }
        let mut found = Vec::new();
        // One library file writes the same receiver many times.
        let mut classes: std::collections::HashMap<(&Url, *const Syn, &str), bool> = Default::default();
        let seen = files.len();
        files.extend(unseen);
        for (index, file) in files.into_iter().enumerate() {
            let unimported = index >= seen;
            // A project file of a package the file does not import: its
            // extensions of a type parameter or `Any` are listed as the
            // not imported ones of a library.
            let foreign = !unimported
                && index > 0
                && !file.library
                && !packages.contains(&self.package(file).unwrap_or_default());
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
                let receiver_written = declaration.child("receiver").map_or("", |node| node.text.as_str());
                let simple = written
                    .name
                    .rsplit('.')
                    .next()
                    .unwrap_or(&written.name)
                    .to_owned();
                let introduced = type_parameter_names(declaration);
                let projected_in_receiver = declaration.child("receiver").is_some_and(|node| {
                    node.text.contains("out ") || node.text.contains("in ")
                });
                let mut bindings = Bindings::new();
                let rank = if introduced.contains(&simple) {
                    bindings.insert(simple.clone(), receiver.clone());
                    generic_rank
                } else if simple == "Any" {
                    generic_rank
                } else if let Some(at) = family.iter().enumerate().position(|(index, member)| {
                    mutable_names[index] == Some(simple.as_str())
                        || member.name.text == simple
                            && *classes
                                .entry((&file.uri, std::ptr::from_ref(member.node), receiver_written))
                                .or_insert_with(|| self.names_class(&written, file, member))
                }) {
                    let declared = type_parameter_names(family[at].node);
                    let mut fits = true;
                    for (index, argument) in written.arguments.iter().enumerate() {
                        if argument.name == "*" || argument.name == "?" {
                            continue;
                        }
                        // `Array<out E>` is not an `Array<T?>`: only a bare
                        // `T` takes a projected argument (by capture), and
                        // a declaration-site `out T` needs no projection.
                        if at == 0
                            && argument.nullable
                            && !projected_in_receiver
                            && introduced.contains(&argument.name)
                            && receiver.arguments.get(index).is_some_and(|given| given.wildcard.is_some())
                            && !declares_variance(family[at].node, index)
                        {
                            fits = false;
                        }
                        let actual = declared
                            .get(index)
                            .and_then(|parameter| family[at].bindings.get(parameter));
                        if introduced.contains(&argument.name) {
                            if let Some(actual) = actual {
                                let mut bound = matched(argument, actual);
                                // What a Java class passes to a supertype
                                // is a platform type for Kotlin
                                // (`Iterable<S>` of `ServiceLoader<S>`).
                                if at > 0 && features(family[0].file.language).declares_platform_types() {
                                    mark_platform(&mut bound);
                                }
                                bindings.insert(argument.name.clone(), bound);
                            }
                        } else if let Some(actual) = actual
                            && actual.name != argument.name
                            && let Some(inner) = self
                                .family_at(actual, from, origin)
                                .into_iter()
                                .find(|member| member.name.text == argument.name)
                            && !argument.arguments.is_empty()
                        {
                            // A type that is one (`JsonNode` is an
                            // `Iterable<JsonNode>`) gives the arguments
                            // of that one.
                            let declared_inner = type_parameter_names(inner.node);
                            for (position, written_inner) in argument.arguments.iter().enumerate() {
                                if introduced.contains(&written_inner.name)
                                    && let Some(given) = declared_inner
                                        .get(position)
                                        .and_then(|parameter| inner.bindings.get(parameter))
                                {
                                    let mut bound = matched(written_inner, given);
                                    if features(inner.file.language).declares_platform_types() {
                                        mark_platform(&mut bound);
                                    }
                                    bindings.insert(written_inner.name.clone(), bound);
                                }
                            }
                        } else if actual.is_some_and(|actual| {
                            actual.name != argument.name
                                && actual.name != "*"
                                // A type that is one (`JsonNode` is an
                                // `Iterable<JsonNode>`) fits as well.
                                && !self
                                    .family_at(actual, from, origin)
                                    .iter()
                                    .any(|member| member.name.text == argument.name)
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
                            bindings.insert(argument.name.clone(), matched(argument, actual));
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
                    unimported: unimported || foreign && rank == generic_rank,
                });
            }
        }
        found
    }
}

impl Snapshot {
    /// The names of the extensions starting with `prefix` a value of type
    /// `receiver` has, where the file at `from` sees them: `first`, `map`
    /// of a `List`.
    pub fn extension_names(&self, receiver: &Type, prefix: &str, from: &FileView) -> Vec<String> {
        if !features(from.language).has_top_level_functions() {
            return Vec::new();
        }
        let receiver = &features(from.language).receiver_type(receiver);
        let family = self
            .of_type(receiver, from)
            .map(|owner| self.with_supertypes(&owner))
            .unwrap_or_default();
        let mut receivers: Vec<String> = family.iter().map(|member| member.name.text.clone()).collect();
        receivers.extend([receiver.name.clone(), "Any".to_owned(), "*".to_owned()]);
        let packages = self.packages_seen(from, None);
        let mut names: Vec<String> = Vec::new();
        for file in self.every_file() {
            let seen =
                file.uri == from.uri || packages.contains(&self.package(file).unwrap_or_default());
            if !seen || file.library {
                continue;
            }
            for function in top_level_functions(file) {
                let (Some(written), Some(named)) =
                    (function.child("receiver"), function.child("name"))
                else {
                    continue;
                };
                let written = type_of_node(written);
                let generic = type_parameter_names(function).contains(&written.name);
                let key = if generic { "*" } else { written.name.as_str() };
                if receivers.iter().any(|receiver| receiver == key)
                    && (generic || self.fits_family(&written, file, &family))
                    && named.text.starts_with(prefix)
                    && !names.contains(&named.text)
                {
                    names.push(named.text.clone());
                }
            }
        }
        if let Some(libraries) = &self.libraries {
            for receiver in &receivers {
                for (key, files) in libraries.functions_starting(&extension_key(receiver, prefix)) {
                    let name = key.split_once('.').map_or(key.as_str(), |(_, name)| name);
                    let seen = files.iter().any(|file| packages.contains(&file.package));
                    // A class of the workspace or of a library, unlike one of
                    // Java or Kotlin, often shares its simple name: read the
                    // extensions to see which class they are written for.
                    let own = family.iter().any(|member| {
                        member.name.text == *receiver && !self.is_platform_class(member)
                    });
                    if seen
                        && !names.iter().any(|known| known == name)
                        && (!own || self.library_extension_fits(receiver, name, &packages, &family))
                    {
                        names.push(name.to_owned());
                    }
                }
            }
        }
        names
    }

    /// Whether an extension of `file` on `written` is one of a value whose
    /// class and supertypes are `family`: no class of the family has that
    /// simple name, or one of them is the class written.
    pub(super) fn fits_family(&self, written: &Type, file: &FileView, family: &[Found]) -> bool {
        let mut named = family.iter().filter(|member| member.name.text == written.name).peekable();
        named.peek().is_none() || named.any(|member| self.names_class(written, file, member))
    }

    fn library_extension_fits(&self, receiver: &str, name: &str, packages: &[String], family: &[Found]) -> bool {
        packages.iter().any(|package| {
            self.library_extension_files(receiver, name, package).into_iter().any(|file| {
                top_level_functions(file).into_iter().any(|function| {
                    function.child("name").is_some_and(|named| named.text == name)
                        && function
                            .child("receiver")
                            .map(type_of_node)
                            .is_some_and(|written| self.fits_family(&written, file, family))
                })
            })
        })
    }

    fn is_platform_class(&self, class: &Found) -> bool {
        let name = self.qualified_type_name(class.file, class.node);
        name.starts_with("kotlin.") || name.starts_with("java.")
    }

    /// Whether `written`, a receiver type of an extension of the file
    /// `declaring`, is the class `member` of a value's type and not another
    /// class with the same simple name (`TypeHint.Builder` is not an
    /// `Assertion.Builder`). Kotlin specification, "Subtyping rules": a
    /// classifier type is a subtype only of the supertypes it declares.
    pub(super) fn names_class(&self, written: &Type, declaring: &FileView, member: &Found) -> bool {
        let Some(named) = self
            .of_type(written, declaring)
            .filter(|named| is_type_declaration(named.node))
        else {
            return true;
        };
        let there = self.qualified_type_name(named.file, named.node);
        let here = self.qualified_type_name(member.file, member.node);
        // Kotlin maps some of its classes to classes of Java
        // (`kotlin.collections.List` is `java.util.List`).
        let mapped = |kotlin: &str, java: &str| kotlin.starts_with("kotlin.") && java.starts_with("java.");
        there == here || mapped(&there, &here) || mapped(&here, &there)
    }
}

/// Whether the type parameter at `index` of the class `node` is written
/// `out T` or `in T`.
fn declares_variance(node: &Syn, index: usize) -> bool {
    node.child("type_parameters")
        .and_then(|parameters| parameters.all("type_parameter").nth(index))
        .is_some_and(|parameter| {
            let text = parameter.text.trim_start();
            text.starts_with("out ") || text.starts_with("in ")
        })
}

/// `String` as `String!`: Kotlin's platform type of what Java wrote.
pub fn mark_platform(bound: &mut Type) {
    if !bound.nullable && bound.dimensions == 0 && !bound.name.ends_with('!') && bound.name != "*" && bound.name != "?" {
        bound.name.push('!');
    }
}

/// The arguments of `written` marked as platform types, so that a Kotlin
/// call chain over them can write them so.
pub fn mark_platform_arguments(written: &mut Type) {
    for argument in &mut written.arguments {
        argument.platform = true;
    }
}

/// What the type parameter `written` stands for, given the argument `actual`
/// of the receiver: `T` of `Array<out T>` given `Array<out E>` is `E`, the
/// projection is matched and is not part of what `T` stands for.
fn matched(written: &Type, actual: &Type) -> Type {
    let mut bound = actual.clone();
    if written.wildcard.is_some() {
        bound.wildcard = None;
    }
    bound
}

/// The part of a source file's path before its `/src/<set>/` directory: the
/// module a Gradle or Maven layout puts it in, and the source set after it.
fn module_and_set(uri: &Url) -> Option<(&str, &str)> {
    let path = uri.path();
    let at = path.find("/src/")?;
    let set = path[at + "/src/".len()..].split('/').next()?;
    Some((&path[..at], set))
}

/// Whether the file at `declaring` is one the file at `from` compiles with:
/// the test sources of a module are seen by that module's tests only, and
/// anything else of another module is seen as a library would be (the
/// caller decides which). A file outside a `src/<set>/` layout is seen.
pub fn sees_source_set(from: &Url, declaring: &Url) -> bool {
    match (module_and_set(from), module_and_set(declaring)) {
        (Some(here), Some(there)) if there.1 == "test" => here == there,
        _ => true,
    }
}

/// Whether an `internal` declaration of the file at `declaring` is visible
/// from the file at `from`: both are in one module (no layout: one module).
pub fn same_module(from: &Url, declaring: &Url) -> bool {
    match (module_and_set(from), module_and_set(declaring)) {
        (Some(here), Some(there)) => here.0 == there.0,
        _ => true,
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
                    parameter.split(':').next().unwrap_or(parameter).trim().to_owned()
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

#[cfg(test)]
mod tests {
    use super::*;

    fn uri(path: &str) -> Url {
        Url::parse(&format!("file:///w/{path}")).unwrap()
    }

    #[test]
    fn test_sources_are_seen_by_the_tests_of_their_own_module_only() {
        let main = uri("core/src/main/kotlin/A.kt");
        let test = uri("core/src/test/kotlin/B.kt");
        assert!(!sees_source_set(&main, &test));
        assert!(sees_source_set(&test, &test));
        assert!(sees_source_set(&test, &main));
        assert!(!sees_source_set(&uri("jackson/src/test/kotlin/C.kt"), &test));
        assert!(sees_source_set(&uri("/com/demo/A.kt"), &uri("/com/demo/B.kt")));
    }

    #[test]
    fn an_extension_of_another_class_of_the_same_name_is_no_candidate() {
        use crate::indexer::Indexer;
        let sources = [
            ("api/Api.kt", "package api\n\nclass Assertion {\n    class Builder\n}\n"),
            ("hint/Hint.kt", "package hint\n\nclass Hint {\n    class Builder\n}\n\nfun Hint.Builder.qualified() {}\n"),
            ("web/Web.kt", "package web\n\nimport hint.Hint.Builder\n\nfun Builder.imported() {}\n"),
            ("Main.kt", "import api.Assertion\nimport hint.*\n\nfun Assertion.Builder.fitting() {}\n\nfun go(builder: Assertion.Builder) {\n    builder.\n}\n"),
        ];
        let indexer = Indexer::new();
        for (path, text) in sources {
            indexer.open(uri(path), text.to_owned(), Language::Kotlin);
        }
        let snapshot = indexer.snapshot();
        let file = snapshot.file(&uri("Main.kt")).unwrap();
        let at = Position { line: 6, column: 12 };
        let mut receiver = Type::named("Builder");
        receiver.qualifier = Some("Assertion".to_owned());
        let names: Vec<&str> = snapshot
            .extension_candidates(&receiver, file, at)
            .iter()
            .map(|candidate| candidate.found.name.text.as_str())
            .collect();
        assert_eq!(names, ["fitting"]);
    }

    #[test]
    fn internal_declarations_are_seen_inside_one_module() {
        let main = uri("core/src/main/kotlin/A.kt");
        assert!(same_module(&main, &uri("core/src/test/kotlin/B.kt")));
        assert!(!same_module(&main, &uri("jackson/src/main/kotlin/C.kt")));
        assert!(same_module(&uri("/com/demo/A.kt"), &uri("/com/demo/B.kt")));
    }
}
