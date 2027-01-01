//! Where a declaration is used: every identifier of the workspace that means the same declaration, in code and in Javadoc.

use super::*;

/// Where a declaration is used: every identifier of the workspace that
/// means the same declaration. A use is found by resolving it, so a
/// comment, a string and a name of something else are left out by
/// construction.
impl Snapshot {
    pub fn uses_of(&self, declaration: &Found<'_>) -> Vec<(&Url, Position)> {
        self.uses_in(declaration, None)
    }

    /// [`Self::uses_of`] in one file, or in every file when none is given.
    /// Each file that spells the name is searched on a core of its own
    /// share: a name is resolved where it is written, and a workspace
    /// writes a popular type's name hundreds of times.
    pub fn uses_in<'a>(
        &'a self,
        declaration: &Found<'_>,
        only: Option<&Url>,
    ) -> Vec<(&'a Url, Position)> {
        let wanted = (&declaration.file.uri, declaration.selection());
        let name = declaration.name.text.as_str();
        // A library is read, not searched: its uses are not the workspace's.
        let files: Vec<&'a FileView> = self
            .files
            .iter()
            .filter(|file| !file.library && only.is_none_or(|only| file.uri == *only))
            .filter(|file| file.text.contains(name))
            .collect();
        let uses_in_file = |file: &&'a FileView| self.uses_in_file(file, name, wanted);
        // The largest files first, each taken by whichever core is free:
        // a few files hold most of the uses.
        let mut files = files;
        files.sort_by_key(|file| std::cmp::Reverse(file.text.len()));
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .min(files.len());
        let mut places: Vec<(&'a Url, Position)> = if threads <= 1 {
            files.iter().flat_map(uses_in_file).collect()
        } else {
            let next = std::sync::atomic::AtomicUsize::new(0);
            std::thread::scope(|scope| {
                let searches: Vec<_> = (0..threads)
                    .map(|_| {
                        scope.spawn(|| {
                            let mut places = Vec::new();
                            loop {
                                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                                let Some(file) = files.get(index) else {
                                    break places;
                                };
                                places.extend(uses_in_file(file));
                            }
                        })
                    })
                    .collect();
                searches
                    .into_iter()
                    .flat_map(|search| search.join().unwrap_or_default())
                    .collect()
            })
        };
        places.sort_by(|left, right| (left.0.as_str(), left.1).cmp(&(right.0.as_str(), right.1)));
        places.dedup();
        places
    }

    /// [`Self::uses_of`] for several declarations of one name at once (a
    /// method and those it overrides or is overridden by): each workspace
    /// file is read once, and each use says which of `declarations` it means.
    pub fn uses_of_any<'a>(
        &'a self,
        declarations: &[&Found<'_>],
    ) -> Vec<(&'a Url, Position, usize)> {
        let Some(first) = declarations.first() else {
            return Vec::new();
        };
        let name = first.name.text.as_str();
        let wanted: Vec<(&Url, Position)> = declarations
            .iter()
            .map(|declaration| (&declaration.file.uri, declaration.selection()))
            .collect();
        let files: Vec<&'a FileView> = self
            .files
            .iter()
            .filter(|file| !file.library && file.text.contains(name))
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .min(files.len().max(1));
        let chunk = files.len().div_ceil(threads).max(1);
        let wanted = &wanted;
        let mut places: Vec<(&'a Url, Position, usize)> = std::thread::scope(|scope| {
            let workers: Vec<_> = files
                .chunks(chunk)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .flat_map(|file| self.uses_in_file_any(file, name, wanted))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap_or_default())
                .collect()
        });
        places.sort_by(|left, right| {
            (left.0.as_str(), left.1, left.2).cmp(&(right.0.as_str(), right.1, right.2))
        });
        places.dedup();
        places
    }

    /// [`Self::uses_of`] in the libraries' sources: where they write the
    /// name meaning the declaration.
    pub fn library_uses_of<'a>(&'a self, declaration: &Found<'_>) -> Vec<(&'a Url, Position)> {
        self.library_uses_of_any(&[declaration])
            .into_iter()
            .map(|(uri, at, _)| (uri, at))
            .collect()
    }

    /// [`Self::library_uses_of`] for several declarations of one name at
    /// once (a method and those it overrides or is overridden by), each
    /// use resolved once, with which of `declarations` it means.
    pub fn library_uses_of_any<'a>(
        &'a self,
        declarations: &[&Found<'_>],
    ) -> Vec<(&'a Url, Position, usize)> {
        if let [declaration] = declarations
            && let Some(uses) = self.library_uses_by_name(declaration)
        {
            return uses.into_iter().map(|(uri, at)| (uri, at, 0)).collect();
        }
        let mut files: Vec<&FileView> = Vec::new();
        for declaration in declarations {
            for file in self.library_files_for(declaration) {
                if !files.iter().any(|known| std::ptr::eq(*known, file)) {
                    files.push(file);
                }
            }
        }
        let Some(first) = declarations.first() else {
            return Vec::new();
        };
        let name = first.name.text.as_str();
        let wanted: Vec<(&Url, Position)> = declarations
            .iter()
            .map(|declaration| (&declaration.file.uri, declaration.selection()))
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .min(files.len().max(1));
        let chunk = files.len().div_ceil(threads).max(1);
        let wanted = &wanted;
        let mut places: Vec<(&'a Url, Position, usize)> = std::thread::scope(|scope| {
            let workers: Vec<_> = files
                .chunks(chunk)
                .map(|chunk| {
                    scope.spawn(move || {
                        chunk
                            .iter()
                            .flat_map(|file| self.uses_in_file_any(file, name, wanted))
                            .collect::<Vec<_>>()
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap_or_default())
                .collect()
        });
        places.sort_by(|left, right| (left.0.as_str(), left.1).cmp(&(right.0.as_str(), right.1)));
        places.dedup();
        // Sorted by file: each file's places are one run.
        let declared: Vec<&Url> = declarations
            .iter()
            .map(|declaration| &declaration.file.uri)
            .collect();
        places
            .chunk_by(|left, right| left.0 == right.0)
            .filter(|run| {
                let uri = run[0].0;
                declared.contains(&uri)
                    || self.file(uri).is_none_or(|file| {
                        places_beyond_imports(&file.text, run.iter().map(|(_, at, _)| *at))
                    })
            })
            .flatten()
            .copied()
            .collect()
    }

    /// What a type, or a field or enum constant of one, is to a search by
    /// name ([`crate::indexer::words::Named`]): its package, the types it
    /// is in, and its own name for a member. `None` for anything else, and
    /// for a private member, which only its own file can use.
    pub(super) fn named_target(
        &self,
        declaration: &Found<'_>,
    ) -> Option<(String, Vec<String>, Option<String>, bool)> {
        let modifiers = declaration
            .node
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        if modifiers
            .split_whitespace()
            .any(|written| written == "private")
        {
            return None;
        }
        let package = self.package(declaration.file).unwrap_or_default();
        let path = path_to(&declaration.file.tree, declaration.name.start);
        let types: Vec<&Syn> = path
            .iter()
            .copied()
            .filter(|node| is_type_declaration(node))
            .collect();
        let owner: Vec<String> = types
            .iter()
            .filter_map(|node| node.child("name").map(|name| name.text.clone()))
            .collect();
        if is_type_declaration(declaration.node) {
            return (!owner.is_empty()).then_some((package, owner, None, false));
        }
        let is_field = matches!(
            declaration.node.kind.as_str(),
            "variable_declarator" | "field_declaration" | "constant_declaration" | "enum_constant"
        ) && path.iter().any(|node| {
            matches!(
                node.kind.as_str(),
                "field_declaration" | "constant_declaration" | "enum_constant"
            )
        });
        if !is_field || owner.is_empty() {
            return None;
        }
        Some((
            package,
            owner,
            Some(declaration.name.text.clone()),
            declaration.node.kind == "enum_constant",
        ))
    }

    /// The library files that write `member` and may mean the one `owner`
    /// declares: in its package, or writing its name (to import it,
    /// qualify with it, or name it as a supertype).
    ///
    /// An enum constant is also reached as a bare `case N:` in a switch
    /// over a value of its enum, which a file may get without naming the
    /// enum: those files are kept too.
    pub(super) fn library_files_naming(
        &self,
        package: &str,
        owner: &str,
        member: &str,
        enum_constant: bool,
    ) -> Vec<(LibraryFile, String)> {
        let Some(libraries) = self.libraries.as_ref() else {
            return Vec::new();
        };
        libraries
            .files_containing(member)
            .into_iter()
            .filter(|(file, text)| {
                file.package == package
                    || writes_word(text, owner)
                    || (enum_constant && labels_case(text, member))
            })
            .collect()
    }

    /// The uses of a library type, or of a field or enum constant of one,
    /// in more library files than a search parses ([`LIBRARY_FILES_LIMIT`]):
    /// told from each file's tokens, package and imports
    /// ([`crate::indexer::words::named_uses`]), no file kept parsed. `None`
    /// where the files are few enough to parse and resolve, or for another
    /// kind of declaration: a method's calls need the receivers' types.
    pub(super) fn library_uses_by_name<'a>(
        &'a self,
        declaration: &Found<'_>,
    ) -> Option<Vec<(&'a Url, Position)>> {
        if !declaration.file.library {
            return None;
        }
        let (package, owner, member, enum_constant) = self.named_target(declaration)?;
        let key = format!(
            "{package} {} {}",
            owner.join("."),
            member.as_deref().unwrap_or_default()
        );
        if let Some(known) = self.named_uses.get(&key) {
            return Some(known.iter().map(|(uri, at)| (uri, *at)).collect());
        }
        let libraries = self.libraries.as_ref()?;
        let name = member
            .as_deref()
            .unwrap_or_else(|| owner.last().map_or("", String::as_str));
        let mut candidates = match &member {
            Some(member) => self.library_files_naming(&package, &owner[0], member, enum_constant),
            None => libraries.files_containing(name),
        };
        if candidates.len() <= LIBRARY_FILES_LIMIT {
            return None;
        }
        // A file reaching the constant only through `case N:` cannot tell
        // from its tokens whose `N` it is: it is parsed and resolved.
        candidates.retain(|(file, _)| searches_uses_in(file));
        let (by_case, named_in): (Vec<_>, Vec<_>) =
            candidates.drain(..).partition(|(file, text)| {
                enum_constant && file.package != package && !writes_word(text, &owner[0])
            });
        let candidates = named_in;
        let owner_names: Vec<&str> = owner.iter().map(String::as_str).collect();
        let named = crate::indexer::words::Named {
            package: &package,
            owner: &owner_names,
            member: member.as_deref(),
            enum_constant,
        };
        let java: Vec<&(LibraryFile, String)> = candidates
            .iter()
            .filter(|(file, _)| {
                features(file.language).searches_library_sources() && searches_uses_in(file)
            })
            .collect();
        let threads = std::thread::available_parallelism()
            .map_or(4, std::num::NonZero::get)
            .min(java.len().max(1));
        let chunk = java.len().div_ceil(threads).max(1);
        let named = &named;
        let mut found: Vec<(Url, Position)> = std::thread::scope(|scope| {
            let workers: Vec<_> = java
                .chunks(chunk)
                .map(|chunk| {
                    scope.spawn(move || {
                        let mut found = Vec::new();
                        for (file, text) in chunk {
                            let offsets = crate::indexer::words::named_uses(text, named);
                            let positions: Vec<Position> = offsets
                                .iter()
                                .map(|offset| crate::parser::position_of(text, *offset))
                                .collect();
                            if !places_beyond_imports(text, positions.iter().copied()) {
                                continue;
                            }
                            let Some(uri) = libraries.uri_of(file) else {
                                continue;
                            };
                            self.searched_files.insert(uri.clone(), file.clone());
                            found.extend(positions.into_iter().map(|at| (uri.clone(), at)));
                        }
                        found
                    })
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().unwrap_or_default())
                .collect()
        });
        // The declaration is one of its uses, as jdtls lists it.
        found.push((declaration.file.uri.clone(), declaration.selection()));
        if !by_case.is_empty() {
            let wanted = [(&declaration.file.uri, declaration.selection())];
            let by_case_key = format!("{key} by case");
            let files = self.library_files_where(by_case_key, move |_| by_case.clone());
            for file in files {
                found.extend(
                    self.uses_in_file_any(file, name, &wanted)
                        .into_iter()
                        .map(|(uri, at, _)| (uri.clone(), at)),
                );
            }
        }
        found.sort_by(|left, right| (left.0.as_str(), left.1).cmp(&(right.0.as_str(), right.1)));
        found.dedup();
        let known = self.named_uses.insert(key, found);
        Some(known.iter().map(|(uri, at)| (uri, *at)).collect())
    }

    /// The library files that may use a declaration: none for the
    /// workspace's (a library is compiled without it), its own file for a
    /// private member, its package for a package-private one, and else
    /// those calling or writing its name.
    pub(super) fn library_files_for(&self, declaration: &Found<'_>) -> Vec<&FileView> {
        if !declaration.file.library {
            return Vec::new();
        }
        let name = declaration.name.text.as_str();
        let modifiers = declaration
            .node
            .first("modifiers")
            .map(|modifiers| modifiers.text.as_str())
            .unwrap_or_default();
        let says = |word: &str| modifiers.split_whitespace().any(|written| written == word);
        let package = self.package(declaration.file).unwrap_or_default();
        let owner_is_interface = path_to(&declaration.file.tree, declaration.node.start)
            .iter()
            .rev()
            .filter(|node| !std::ptr::eq(**node, declaration.node))
            .find(|node| is_type_declaration(node))
            .is_some_and(|owner| {
                matches!(
                    owner.kind.as_str(),
                    "interface_declaration" | "annotation_type_declaration"
                )
            });
        // An enum constant is public without saying so.
        let package_private = !says("public")
            && !says("protected")
            && !owner_is_interface
            && declaration.node.kind != "enum_constant";
        let files = if says("private") {
            self.file(&declaration.file.uri).into_iter().collect()
        } else if is_callable(declaration.node)
            && declaration.node.kind != "constructor_declaration"
        {
            self.library_files_calling(name)
        } else if let Some((package, owner, Some(member), enum_constant)) =
            self.named_target(declaration)
        {
            // A field is used where its type is written too.
            let owner = owner[0].clone();
            self.library_files_where(format!("{member} with {owner} in {package}"), |_| {
                self.library_files_naming(&package, &owner, &member, enum_constant)
            })
        } else {
            self.library_files_containing(name)
        };
        files
            .into_iter()
            .filter(|file| !package_private || self.package(file).unwrap_or_default() == package)
            .filter(|file| {
                file.uri == declaration.file.uri
                    || self
                        .searched_files
                        .get(&file.uri)
                        .is_none_or(|searched| searches_uses_in(&searched))
            })
            .collect()
    }

    /// Where `file` writes `name` meaning one of the declarations at
    /// `wanted`, and which.
    pub(super) fn uses_in_file_any<'a>(
        &'a self,
        file: &'a FileView,
        name: &str,
        wanted: &[(&Url, Position)],
    ) -> Vec<(&'a Url, Position, usize)> {
        let mut places = Vec::new();
        for node in file.tree.walk() {
            if !is_identifier(node) || node.text != name {
                continue;
            }
            let Some(found) = self.declaration_at(&file.uri, node.start) else {
                continue;
            };
            let here = (&found.file.uri, found.selection());
            if let Some(index) = wanted.iter().position(|wanted| *wanted == here) {
                places.push((&file.uri, node.start, index));
            }
        }
        places
    }

    /// Where `file` writes `name` meaning the declaration at `wanted`.
    pub(super) fn uses_in_file<'a>(
        &'a self,
        file: &'a FileView,
        name: &str,
        wanted: (&Url, Position),
    ) -> Vec<(&'a Url, Position)> {
        let mut places = Vec::new();
        for node in file.tree.walk() {
            if !is_identifier(node) || node.text != name {
                continue;
            }
            let Some(found) = self.declaration_at(&file.uri, node.start) else {
                continue;
            };
            if (&found.file.uri, found.selection()) == wanted {
                places.push((&file.uri, node.start));
            }
        }
        places
    }

    /// Where the other language reaches a declaration by another name: a
    /// Kotlin property through its Java `getRadius()` and `setRadius()`,
    /// a Java getter read from Kotlin as the property `radius`. Only a
    /// search lists these: a rename has to write each one differently.
    pub fn accessor_uses_of<'a>(&'a self, declaration: &Found<'_>) -> Vec<(&'a Url, Position)> {
        self.accessor_uses_named(declaration)
            .into_iter()
            .map(|(uri, at, _)| (uri, at))
            .collect()
    }

    /// What a rename of a Kotlin property writes where Java calls its
    /// accessors: `(file, place, length of the old name, new name)`, the
    /// getter and setter each named after `new_name`.
    pub fn accessor_renames_of<'a>(
        &'a self,
        declaration: &Found<'_>,
        new_name: &str,
    ) -> Vec<(&'a Url, Position, usize, String)> {
        if !is_kotlin_property(declaration.node) {
            return Vec::new();
        }
        self.accessor_uses_named(declaration)
            .into_iter()
            .map(|(uri, at, written)| {
                let renamed = interop::renamed_accessor(&declaration.name.text, &written, new_name);
                (uri, at, written.chars().count(), renamed)
            })
            .collect()
    }

    /// [`Self::accessor_uses_of`] with the name each one is written by.
    fn accessor_uses_named<'a>(
        &'a self,
        declaration: &Found<'_>,
    ) -> Vec<(&'a Url, Position, String)> {
        let name = declaration.name.text.as_str();
        let Some((other, names)) = interop::accessor_names(
            declaration.file.language,
            name,
            declares_kotlin_property(declaration),
            declaration.node.kind == "method_declaration"
                && parameters_of(declaration.node).is_empty(),
            jvm_name_of(declaration.node),
        ) else {
            return Vec::new();
        };
        let wanted = (&declaration.file.uri, declaration.selection());
        let mut places = Vec::new();
        for name in &names {
            for file in self.files.iter().filter(|file| {
                !file.library && file.language == other && file.text.contains(name.as_str())
            }) {
                places.extend(
                    self.uses_in_file(file, name, wanted)
                        .into_iter()
                        .map(|(uri, at)| (uri, at, name.clone())),
                );
            }
        }
        places
    }
}

/// Where javadoc comments name a declaration — `{@link Type#member(String)}`,
/// `{@linkplain …}`, `{@value …}`, `@see`, `@throws` — which jdtls lists
/// among its references and renames with it.
impl Snapshot {
    pub fn javadoc_uses_of<'a>(&'a self, declaration: &Found<'_>) -> Vec<(&'a Url, Position)> {
        if !features(declaration.file.language).has_javadoc() {
            return Vec::new();
        }
        let wanted = (&declaration.file.uri, declaration.selection());
        let name = declaration.name.text.as_str();
        let mut places = Vec::new();
        for file in self
            .files
            .iter()
            .filter(|file| !file.library && file.text.contains(name))
        {
            if !features(file.language).has_javadoc() {
                continue;
            }
            for comment in file.tree.walk() {
                if comment.kind != "block_comment"
                    || !comment.text.starts_with("/**")
                    || !comment.text.contains(name)
                {
                    continue;
                }
                for (written, start) in javadoc_references(comment) {
                    for (at, found) in
                        self.javadoc_reference_names(file, comment, &written, start, name)
                    {
                        if (&found.file.uri, found.selection()) == wanted {
                            places.push((&file.uri, at));
                        }
                    }
                }
            }
        }
        places
    }

    /// The names called `name` in a javadoc reference written at `start`,
    /// each with what it means: the types of `pkg.Outer.Inner`, and the
    /// member after `#`, its overload picked by the parameter types written.
    pub(super) fn javadoc_reference_names<'a>(
        &'a self,
        file: &'a FileView,
        comment: &Syn,
        written: &str,
        start: Position,
        name: &str,
    ) -> Vec<(Position, Found<'a>)> {
        let mut named = Vec::new();
        let (type_part, member_part) = match written.split_once('#') {
            Some((type_part, member)) => (type_part, Some(member)),
            None => (written, None),
        };
        let column_of = |offset: usize| Position {
            line: start.line,
            column: start.column + written[..offset].encode_utf16().count() as u32,
        };
        // A type named with its qualifier is reported where the qualifier
        // starts, as jdtls reports `org.demo.Outer.Inner`.
        let mut offset = 0;
        for segment in type_part.split('.') {
            if segment == name
                && let Some(found) = self.type_named(&type_part[..offset + segment.len()], file)
            {
                named.push((column_of(0), found));
            }
            offset += segment.len() + 1;
        }
        let Some(member) = member_part else {
            return named;
        };
        let (member_name, written_parameters) = match member.split_once('(') {
            Some((member_name, rest)) => (member_name, Some(rest.trim_end_matches(')'))),
            None => (member, None),
        };
        // The types of `#member(Document, int)` are references too.
        if let Some(written_parameters) = written_parameters {
            let mut offset = type_part.len() + 1 + member_name.len() + 1;
            for parameter in written_parameters.split(',') {
                let leading = parameter.len() - parameter.trim_start().len();
                let type_written = parameter.split_whitespace().next().unwrap_or_default();
                let raw = type_written
                    .split('<')
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches("...");
                let raw = raw.trim_end_matches("[]");
                if raw.rsplit('.').next() == Some(name)
                    && let Some(found) = self.type_named(raw, file)
                {
                    named.push((column_of(offset + leading), found));
                }
                offset += parameter.len() + 1;
            }
        }
        if member_name != name {
            return named;
        }
        let owner = if type_part.is_empty() {
            self.documented_type(file, comment)
        } else {
            self.type_named(type_part, file)
        };
        let Some(owner) = owner else {
            return named;
        };
        let candidates = self.members_called(&owner, name);
        let wanted_types: Option<Vec<String>> = written_parameters.map(|written_parameters| {
            written_parameters
                .split(',')
                .map(str::trim)
                .filter(|parameter| !parameter.is_empty())
                .map(|parameter| {
                    // `String name` or `java.lang.String`: the type, simply named.
                    let written = parameter.split_whitespace().next().unwrap_or(parameter);
                    let raw = written
                        .split('<')
                        .next()
                        .unwrap_or(written)
                        .trim_end_matches("...");
                    let simple = raw.rsplit('.').next().unwrap_or(raw);
                    format!(
                        "{simple}{}",
                        if written.ends_with("...") { "..." } else { "" }
                    )
                })
                .collect()
        });
        let chosen = candidates.into_iter().find(|candidate| {
            let Some(wanted_types) = &wanted_types else {
                return true;
            };
            if !matches!(
                candidate.node.kind.as_str(),
                "method_declaration" | "constructor_declaration"
            ) {
                return false;
            }
            let declared: Vec<String> = parameters(candidate.node, &Bindings::new())
                .into_iter()
                .map(|parameter| {
                    let raw = parameter
                        .written
                        .split('<')
                        .next()
                        .unwrap_or_default()
                        .to_owned();
                    let raw = raw.rsplit('.').next().unwrap_or_default().to_owned();
                    let dimensions = "[]".repeat(parameter.written.matches("[]").count());
                    let raw = raw.trim_end_matches("[]").to_owned();
                    if parameter.spread {
                        format!("{raw}{dimensions}...")
                    } else {
                        format!("{raw}{dimensions}")
                    }
                })
                .collect();
            declared == *wanted_types
        });
        if let Some(chosen) = chosen {
            named.push((column_of(type_part.len() + 1), chosen));
        }
        named
    }

    /// The type a javadoc's `#member` belongs to: the type it documents,
    /// else the one it is written in.
    pub(super) fn documented_type<'a>(
        &'a self,
        file: &'a FileView,
        comment: &Syn,
    ) -> Option<Found<'a>> {
        let after = path_to(&file.tree, comment.start)
            .into_iter()
            .rev()
            .find_map(|parent| {
                let index = parent
                    .children
                    .iter()
                    .position(|child| child.start == comment.start && child.kind == comment.kind)?;
                parent.children[index + 1..]
                    .iter()
                    .find(|next| !matches!(next.kind.as_str(), "line_comment" | "block_comment"))
            });
        if let Some(documented) = after.filter(|node| is_type_declaration(node)) {
            return self.enclosing(file, documented.child("name")?.start);
        }
        self.enclosing(file, comment.start)
    }
}

/// The references a javadoc comment writes, each with where it starts:
/// what follows `{@link`, `{@linkplain`, `{@value`, `@see`, `@throws` and
/// `@exception`, on the same line or the next.
pub(super) fn javadoc_references(comment: &Syn) -> Vec<(String, Position)> {
    pub(super) const TAGS: &[&str] = &[
        "{@link",
        "{@linkplain",
        "{@value",
        "@see",
        "@throws",
        "@exception",
    ];
    let text = &comment.text;
    let mut found = Vec::new();
    let position_of = |offset: usize| {
        let before = &text[..offset];
        let line = before.matches('\n').count() as u32;
        let line_start = before.rfind('\n').map_or(0, |at| at + 1);
        let column = before[line_start..].encode_utf16().count() as u32;
        if line == 0 {
            Position {
                line: comment.start.line,
                column: comment.start.column + column,
            }
        } else {
            Position {
                line: comment.start.line + line,
                column,
            }
        }
    };
    for tag in TAGS {
        let mut from = 0;
        while let Some(at) = text[from..].find(tag) {
            let after = from + at + tag.len();
            from = after;
            // `{@link` must not be the start of `{@linkplain`.
            if text[after..].starts_with(|character: char| character.is_alphanumeric()) {
                continue;
            }
            // Spaces, and a line break with the next line's margin.
            let mut start = after;
            let bytes = text.as_bytes();
            let mut crossed = false;
            while start < text.len() {
                match bytes[start] {
                    b' ' | b'\t' | b'\r' => start += 1,
                    b'\n' if !crossed => {
                        crossed = true;
                        start += 1;
                        while start < text.len() && matches!(bytes[start], b' ' | b'\t') {
                            start += 1;
                        }
                        if text[start..].starts_with('*') && !text[start..].starts_with("*/") {
                            start += 1;
                        }
                    }
                    _ => break,
                }
            }
            let mut end = start;
            let mut depth = 0usize;
            for (offset, character) in text[start..].char_indices() {
                match character {
                    '(' => depth += 1,
                    ')' => depth = depth.saturating_sub(1),
                    '}' if depth == 0 => break,
                    _ if character.is_whitespace() && depth == 0 => break,
                    _ => {}
                }
                end = start + offset + character.len_utf8();
            }
            let written = text[start..end].replace(['\n', '\r', '*'], " ");
            let written: String = written.split_whitespace().collect::<Vec<_>>().join(" ");
            if !written.is_empty() && !written.starts_with('"') && !written.starts_with('<') {
                found.push((written, position_of(start)));
            }
        }
    }
    found
}
