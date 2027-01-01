//! Finding things by name: the library files read for a name, the types a name means from a file, the members of a type and the overload a call picks.

use super::rules::modifiers_say;
use super::*;

impl Snapshot {
    /// These files, and no library to read more from.
    pub fn new(files: Vec<FileView>) -> Self {
        Self {
            files,
            libraries: None,
            read: elsa::sync::FrozenVec::new(),
            declared_types: elsa::sync::FrozenMap::new(),
            members: elsa::sync::FrozenMap::new(),
            types_named: elsa::sync::FrozenMap::new(),
            library_packages: elsa::sync::FrozenMap::new(),
            ancestors: elsa::sync::FrozenMap::new(),
            extending: std::sync::OnceLock::new(),
            searched: elsa::sync::FrozenMap::new(),
            named_uses: elsa::sync::FrozenMap::new(),
            searched_files: dashmap::DashMap::new(),
            method_names: dashmap::DashMap::new(),
            certain_types: dashmap::DashMap::new(),
            project: None,
            java_level: None,
        }
    }

    /// Every library source file that writes `word`, read into the
    /// snapshot (not extracted): what a search for uses looks through
    /// beyond the workspace, as jdtls searches the libraries too.
    pub fn library_files_containing(&self, word: &str) -> Vec<&FileView> {
        self.library_files_where(word.to_owned(), |libraries| {
            libraries.files_containing(word)
        })
    }

    /// The library files that call (or declare) a method called `name`,
    /// read into the snapshot.
    pub fn library_files_calling(&self, name: &str) -> Vec<&FileView> {
        self.library_files_where(format!("calls {name}"), |libraries| {
            libraries.files_calling(name)
        })
    }

    /// The library files whose types may extend a type called `name`
    /// ([`crate::indexer::words::supertype_names`]), read into the
    /// snapshot.
    pub fn library_files_extending(&self, name: &str) -> Vec<&FileView> {
        self.library_files_where(format!("extends {name}"), |libraries| {
            libraries.files_extending(name)
        })
    }

    pub(super) fn library_files_where(
        &self,
        key: String,
        search: impl Fn(&Libraries) -> Vec<(LibraryFile, String)>,
    ) -> Vec<&FileView> {
        let uris: &[Url] = match self.searched.get(&key) {
            Some(uris) => uris,
            None => {
                let Some(libraries) = self.libraries.as_ref() else {
                    return Vec::new();
                };
                let mut found = search(libraries);
                // A name the libraries write in thousands of files
                // (`equals`, `getMessage`) would take a minute and gigabytes
                // to search through: past the limit they are left out, and
                // only the workspace answers.
                if found.len() > LIBRARY_FILES_LIMIT {
                    found.clear();
                }
                let unread: Vec<(LibraryFile, String, Url)> = found
                    .into_iter()
                    .filter_map(|(file, text)| {
                        let uri = libraries.uri_of(&file)?;
                        Some((file, text, uri))
                    })
                    .collect();
                // Parsed on every core: a common name is written in
                // hundreds of the JDK's files.
                let threads = std::thread::available_parallelism()
                    .map_or(4, std::num::NonZero::get)
                    .min(unread.len().max(1));
                let chunk = unread.len().div_ceil(threads).max(1);
                let parsed: Vec<(LibraryFile, Url, Option<FileView>)> =
                    std::thread::scope(|scope| {
                        let workers: Vec<_> = unread
                            .chunks(chunk)
                            .map(|chunk| {
                                scope.spawn(move || {
                                    chunk
                                        .iter()
                                        .map(|(file, text, uri)| {
                                            let known =
                                                self.every_file().any(|known| known.uri == *uri);
                                            let view = (!known).then(|| FileView {
                                                uri: uri.clone(),
                                                language: file.language,
                                                text: Arc::new(text.clone()),
                                                tree: Arc::new(
                                                    crate::parser::syntax(file.language).tree(text),
                                                ),
                                                library: true,
                                            });
                                            (file.clone(), uri.clone(), view)
                                        })
                                        .collect::<Vec<_>>()
                                })
                            })
                            .collect();
                        workers
                            .into_iter()
                            .flat_map(|worker| worker.join().unwrap_or_default())
                            .collect()
                    });
                let mut uris = Vec::new();
                for (file, uri, view) in parsed {
                    if let Some(view) = view
                        && !self.every_file().any(|known| known.uri == uri)
                    {
                        self.read.push(Box::new(view));
                    }
                    self.searched_files.insert(uri.clone(), file);
                    uris.push(uri);
                }
                self.searched.insert(key, uris)
            }
        };
        uris.iter().filter_map(|uri| self.file(uri)).collect()
    }

    /// Writes a library file an answer names into the cache, so a client
    /// can open it: a searched file is read, not extracted.
    pub fn extract_if_searched(&self, uri: &Url) {
        let (Some(libraries), Some(file)) = (self.libraries.as_ref(), self.searched_files.get(uri))
        else {
            return;
        };
        if let Some(view) = self.file(uri) {
            libraries.extract(&file, &view.text);
        }
    }

    /// The type declared in `file` called `name`, if any: [`types_of`],
    /// listed once.
    pub(super) fn declared_type<'a>(&self, file: &'a FileView, name: &str) -> Option<&'a Syn> {
        let key = Arc::as_ptr(&file.tree) as usize;
        let listed = match self.declared_types.get(&key) {
            Some(listed) => listed,
            None => {
                let mut listed = Vec::new();
                type_paths(&file.tree, &mut Vec::new(), &mut listed);
                self.declared_types.insert(key, listed)
            }
        };
        let (_, path) = listed.iter().find(|(declared, _)| declared == name)?;
        let mut node: &'a Syn = &file.tree;
        for index in path {
            node = node.children.get(*index as usize)?;
        }
        Some(node)
    }

    /// The same, reading what else it needs from `libraries`.
    /// The members of `declaration` ([`members_of`]) that `wanted` asks
    /// for, listed once per snapshot.
    pub(super) fn members_named_by<'a>(
        &self,
        declaration: &'a Syn,
        wanted: Wanted<'_>,
    ) -> Vec<(&'a Syn, &'a Syn)> {
        let key = std::ptr::from_ref(declaration) as usize;
        let listed = match self.members.get(&key) {
            Some(listed) => listed,
            None => {
                let all = member_paths(declaration);
                let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
                for (index, (name, _, _)) in all.iter().enumerate() {
                    by_name.entry(name.clone()).or_default().push(index);
                }
                self.members.insert(key, Box::new(Members { all, by_name }))
            }
        };
        let located = |(_, member, name): &MemberPath| {
            Some((at_path(declaration, member)?, at_path(declaration, name)?))
        };
        match wanted {
            Wanted::Named(name) => listed
                .by_name
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|index| located(&listed.all[*index]))
                .collect(),
            Wanted::Every => listed.all.iter().filter_map(located).collect(),
        }
    }

    pub fn reading(mut self, libraries: Option<Arc<Libraries>>) -> Self {
        self.libraries = libraries;
        self
    }

    /// This snapshot asked from `project` ([`LinkProject`]).
    pub fn in_project(mut self, project: Option<LinkProject>) -> Self {
        self.project = project;
        self
    }

    /// This snapshot asked of a file compiled at Java level `level`.
    pub fn at_java_level(mut self, level: Option<u32>) -> Self {
        self.java_level = level;
        self
    }

    /// The libraries this snapshot reads from.
    /// This snapshot with `file` in place of the file at its URI: what is
    /// read of a file as it is about to be (a name completed, a call
    /// closed).
    pub fn with_file(&self, file: FileView) -> Snapshot {
        let uri = file.uri.clone();
        let files = self
            .files
            .iter()
            .filter(|known| known.uri != uri)
            .cloned()
            .chain(std::iter::once(file))
            .collect();
        Snapshot::new(files)
            .reading(self.libraries())
            .in_project(self.project.clone())
    }

    pub fn libraries(&self) -> Option<Arc<Libraries>> {
        self.libraries.clone()
    }

    pub fn file(&self, uri: &Url) -> Option<&FileView> {
        self.every_file().find(|file| &file.uri == uri)
    }

    /// The files the snapshot was taken with: the project's, without the
    /// library files read since.
    pub fn project_files(&self) -> impl Iterator<Item = &FileView> {
        self.files.iter()
    }

    /// The files the snapshot was taken with, then the library files read
    /// since.
    pub(super) fn every_file(&self) -> impl Iterator<Item = &FileView> {
        self.files.iter().chain(self.read.iter())
    }

    /// The library file at `uri` (where [`Libraries::uri_of`] puts it), read
    /// now unless it already is or `uri` is no library file.
    pub fn read_library_at(&self, uri: &Url) -> Option<&FileView> {
        if let Some(known) = self.file(uri) {
            return Some(known);
        }
        let libraries = self.libraries.as_ref()?;
        let stem = std::path::Path::new(uri.path()).file_stem()?.to_str()?;
        let declared = libraries
            .declaring(stem)
            .into_iter()
            .find(|file| libraries.uri_of(file).as_ref() == Some(uri));
        if let Some(file) = declared {
            return self.library_file(&file);
        }
        // A file that declares no type of its name (`JvmClassMapping.kt`)
        // that was read before.
        let loaded = libraries.loaded_at(uri)?;
        Some(self.read.push_get(Box::new(FileView {
            uri: loaded.uri.clone(),
            language: loaded.language,
            text: loaded.text.clone(),
            tree: loaded.tree.clone(),
            library: true,
        })))
    }

    /// A library file, read now unless it already is.
    pub fn library_file(&self, file: &LibraryFile) -> Option<&FileView> {
        let loaded = self.libraries.as_ref()?.load(file)?;
        if let Some(known) = self.every_file().find(|known| known.uri == loaded.uri) {
            return Some(known);
        }
        Some(self.read.push_get(Box::new(FileView {
            uri: loaded.uri.clone(),
            language: loaded.language,
            text: loaded.text.clone(),
            tree: loaded.tree.clone(),
            library: true,
        })))
    }

    /// Library files declaring `name` in `package` (in any package when
    /// none is asked for), files of `prefer`'s language first, each read.
    pub(super) fn library_files<'a>(
        &'a self,
        mut candidates: Vec<LibraryFile>,
        package: Option<&str>,
        prefer: Language,
    ) -> impl Iterator<Item = &'a FileView> {
        candidates.retain(|candidate| package.is_none_or(|wanted| candidate.package == wanted));
        candidates.sort_by_key(|candidate| (candidate.language != prefer, candidate.rank));
        candidates
            .into_iter()
            .take(LIBRARY_FILES_PER_NAME)
            .filter_map(move |candidate| self.library_file(&candidate))
    }

    /// The JDK's own declaration of a type the workspace declares in a
    /// `java` package: the one jdtls reads, the workspace's being none its
    /// search finds.
    pub fn jdk_counterpart<'a>(&'a self, found: &Found<'a>) -> Option<Found<'a>> {
        if found.file.library
            || !features(found.file.language).reserves_java_packages_for_jdk()
            || !is_type_declaration(found.node)
        {
            return None;
        }
        let package = self.package(found.file)?;
        if package != "java" && !package.starts_with("java.") {
            return None;
        }
        let name = found.name.text.as_str();
        let candidates = self.libraries.as_ref()?.declaring(name);
        self.library_files(candidates, Some(&package), found.file.language)
            .find_map(|file| {
                let declaration = file.tree.children.iter().find(|node| {
                    is_type_declaration(node)
                        && node.child("name").is_some_and(|named| named.text == name)
                })?;
                self.declared(file, declaration)
            })
    }

    /// The package a file declares.
    pub(crate) fn package(&self, file: &FileView) -> Option<String> {
        let declaration = file.tree.first("package_declaration")?;
        Some(
            declaration
                .children
                .iter()
                .find(|child| matches!(child.kind.as_str(), "scoped_identifier" | "identifier"))?
                .text
                .clone(),
        )
    }

    /// The declaration of the type called `name`, as the file at `from`
    /// sees it: its own types first, then what it imports by name, then
    /// its package, what it imports on demand, what its language imports
    /// on its own (`java.lang`, `kotlin.collections`), then anything else
    /// the workspace or its libraries declare.
    pub fn type_named<'a>(&'a self, name: &str, from: &'a FileView) -> Option<Found<'a>> {
        let key = (std::ptr::from_ref(from) as usize, name.to_owned());
        let answer = match self.types_named.get(&key) {
            Some(answer) => answer,
            None => {
                let found = self.type_named_uncached(name, from).and_then(|found| {
                    let path = indices_to(&found.file.tree, found.node)?;
                    Some((std::ptr::from_ref(found.file) as usize, path))
                });
                self.types_named.insert(key, Box::new(found))
            }
        };
        let (file, path) = answer.as_ref()?;
        let file = self
            .every_file()
            .find(|known| std::ptr::from_ref(*known) as usize == *file)?;
        self.declared(file, at_path(&file.tree, path)?)
    }

    /// Whether `name` is a type the file at `from` can write by that name:
    /// one it declares, imports, finds in its package or in `java.lang`.
    /// [`Self::type_named`] also answers with a type of any package, which a
    /// file that imports nothing for it does not see.
    pub fn type_is_in_scope(&self, name: &str, from: &FileView) -> bool {
        let Some(found) = self.type_named(name, from) else {
            return false;
        };
        if name.contains('.') || std::ptr::eq(found.file, from) {
            return true;
        }
        let qualified = self.qualified_type_name(found.file, found.node);
        let package = self.package(found.file).unwrap_or_default();
        if qualified
            .strip_prefix(&format!("{package}."))
            .is_some_and(|rest| rest.contains('.'))
        {
            return true;
        }
        let own = self.package(from).unwrap_or_default();
        package == own
            || features(from.language)
                .implicit_packages()
                .contains(&package.as_str())
            || imports(from).into_iter().any(|import| {
                if import.wildcard {
                    import.name == package
                } else {
                    import.visible_name() == name && import.name == qualified
                }
            })
    }

    /// Whether the file at `from` can write the nested type `class` by its
    /// own name `name`: it declares it or imports it.
    pub fn nested_type_is_in_scope(&self, name: &str, class: &Found, from: &FileView) -> bool {
        if std::ptr::eq(class.file, from) {
            return true;
        }
        let qualified = self.qualified_type_name(class.file, class.node);
        imports(from).into_iter().any(|import| {
            if import.wildcard {
                qualified == format!("{}.{name}", import.name)
            } else {
                import.visible_name() == name && import.name == qualified
            }
        })
    }

    /// Whether [`Self::nested_type_is_in_scope`] can hold for a type that
    /// [`Self::type_named`] finds as `name` from `from`: only a file that
    /// declares the name, or has an import that can bring it, sees one.
    pub fn may_see_nested_type(&self, name: &str, from: &FileView) -> bool {
        // A wildcard import of a package brings top-level types only.
        imports(from).iter().any(|import| match import.wildcard {
            true => !self.is_library_package(&import.name),
            false => import.visible_name() == name,
        }) || self.declared_type(from, name).is_some()
    }

    /// [`Libraries::has_package`], asked once for each name.
    fn is_library_package(&self, name: &str) -> bool {
        if let Some(known) = self.library_packages.get(name) {
            return *known;
        }
        let found = self
            .libraries
            .as_ref()
            .is_some_and(|libraries| libraries.has_package(name));
        *self.library_packages.insert(name.to_owned(), Box::new(found))
    }

    pub(super) fn type_named_uncached<'a>(
        &'a self,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if let Some((qualifier, last)) = name.rsplit_once('.') {
            return self.type_qualified(qualifier, last, from);
        }
        if let Some(declaration) = self.declared_type(from, name) {
            // In Kotlin a single-type import hides a top-level type of the
            // file or its package of the same name: `import filepeek.FilePeek`
            // names the library class in the file that declares an
            // `object FilePeek`.
            let hidden = features(from.language).import_hides_declared_type()
                && from
                    .tree
                    .children
                    .iter()
                    .any(|top| std::ptr::eq(top, declaration))
                && imports(from).into_iter().any(|import| {
                    !import.wildcard
                        && import.visible_name() == name
                        && import.qualifier() != self.package(from).unwrap_or_default()
                        && self
                            .type_in_package(
                                import.last_segment(),
                                Some(import.qualifier()),
                                from.language,
                            )
                            .is_some()
                });
            if !hidden {
                return self.declared(from, declaration);
            }
        }
        // A member type the file's classes inherit (`Method` in a class
        // that implements `Connection`) hides an import of the name.
        if features(from.language).inherits_member_types()
            && let Some(found) = self.inherited_member_type(name, from)
        {
            return Some(found);
        }
        let imported = imports(from)
            .into_iter()
            .find(|import| !import.wildcard && import.visible_name() == name);
        let prefer = from.language;
        if let Some(import) = imported {
            // A single-type import decides what the name is: where it names
            // nothing, the name is nothing, not a type of the same name in
            // some other package. An aliased one names its own type.
            let name = import.last_segment();
            return self
                .type_in_package(name, Some(import.qualifier()), prefer)
                .or_else(|| self.type_qualified_without_fallback(import.qualifier(), name, from))
                .or_else(|| {
                    from.library
                        .then(|| self.type_in_relocated_package(name, import.qualifier(), prefer))
                        .flatten()
                });
        }
        let package = self.package(from);
        let own = package.as_deref().unwrap_or("");
        // The package's top-level types, then on-demand imports and
        // `java.lang`; a nested type of the package only after them all.
        if let Some(found) = self.type_in_package_where(name, Some(own), prefer, false) {
            return Some(found);
        }
        let on_demand = imports(from).into_iter().filter(|import| import.wildcard);
        for import in on_demand {
            if let Some(found) = self.type_in_package(name, Some(&import.name), prefer) {
                return Some(found);
            }
        }
        for implicit in features(prefer).implicit_packages() {
            if let Some(found) = self.type_in_package(name, Some(implicit), prefer) {
                return Some(found);
            }
        }
        if let Some(found) = self.type_in_package(name, Some(own), prefer) {
            return Some(found);
        }
        self.type_in_package(name, None, prefer)
    }

    /// A member type called `name` of a supertype of a class `from`
    /// declares. Looking it up resolves supertypes, which looks names up
    /// again: a lookup inside one is not repeated.
    pub(super) fn inherited_member_type<'a>(
        &'a self,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        thread_local! {
            static LOOKING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if LOOKING.with(|looking| looking.replace(true)) {
            return None;
        }
        let found = (|| {
            let classes: Vec<&Syn> = from
                .tree
                .walk()
                .into_iter()
                .filter(|node| is_type_declaration(node))
                .collect();
            let mut seen = Vec::new();
            let mut queue: Vec<Found<'a>> = Vec::new();
            for class in classes {
                if let Some(declared) = self.declared(from, class) {
                    queue.extend(self.supertypes(&declared));
                }
            }
            while let Some(supertype) = queue.pop() {
                let key = (supertype.file.uri.clone(), supertype.node.start);
                if seen.contains(&key) || seen.len() > 32 {
                    continue;
                }
                seen.push(key);
                let member = supertype
                    .node
                    .children
                    .iter()
                    .find(|child| child.field.as_deref() == Some("body"))
                    .and_then(|body| {
                        body.children.iter().find(|child| {
                            is_type_declaration(child)
                                && child.child("name").is_some_and(|named| named.text == name)
                        })
                    });
                if let Some(member) = member {
                    return self.declared(supertype.file, member);
                }
                queue.extend(self.supertypes(&supertype));
            }
            None
        })();
        LOOKING.with(|looking| looking.set(false));
        found
    }

    /// `com.demo.shapes.Circle` is the `Circle` of that package;
    /// `Outer.Inner` is the `Inner` declared inside `Outer`.
    pub(super) fn type_qualified<'a>(
        &'a self,
        qualifier: &str,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        if let Some(found) = self.type_in_package(name, Some(qualifier), from.language) {
            return Some(found);
        }
        let outer = self.type_named(qualifier, from)?;
        let nested = nested_types(outer.node)
            .into_iter()
            .find(|node| node.child("name").is_some_and(|named| named.text == name))?;
        self.declared(outer.file, nested)
    }

    /// `Outer.Inner` of an import, where `Outer` is itself named in full.
    pub(super) fn type_qualified_without_fallback<'a>(
        &'a self,
        qualifier: &str,
        name: &str,
        from: &'a FileView,
    ) -> Option<Found<'a>> {
        let (package, outer) = qualifier.rsplit_once('.').unwrap_or(("", qualifier));
        // `org.demo.Document.OutputSettings`: the outer type may itself be
        // a member type, reached through the types before it.
        let outer = self
            .type_in_package(outer, Some(package), from.language)
            .or_else(|| {
                (!package.is_empty())
                    .then(|| self.type_qualified_without_fallback(package, outer, from))
                    .flatten()
            })?;
        let nested = nested_types(outer.node)
            .into_iter()
            .find(|node| node.child("name").is_some_and(|named| named.text == name))?;
        self.declared(outer.file, nested)
    }

    /// A library type `name` in a package that a build moved below another
    /// one: kotlin-compiler-embeddable's sources write `com.intellij.psi`,
    /// its classes are `org.jetbrains.kotlin.com.intellij.psi`. What an
    /// import of `package` names there, where no type has that package.
    fn type_in_relocated_package<'a>(
        &'a self,
        name: &str,
        package: &str,
        prefer: Language,
    ) -> Option<Found<'a>> {
        let moved = format!(".{package}");
        let mut candidates = self.libraries.as_ref()?.declaring(name);
        candidates.retain(|candidate| candidate.package.ends_with(&moved));
        self.library_files(candidates, None, prefer)
            .find_map(|file| {
                let declaration = file.tree.children.iter().find(|node| {
                    is_type_declaration(node)
                        && node.child("name").is_some_and(|named| named.text == name)
                })?;
                self.declared(file, declaration)
            })
    }

    /// The type called `name` declared in `package` (`""` for the unnamed
    /// one), or in any package when none is asked for: in the snapshot's
    /// files, else in a library file of `prefer`'s language, else of the
    /// other.
    pub(super) fn type_in_package<'a>(
        &'a self,
        name: &str,
        package: Option<&str>,
        prefer: Language,
    ) -> Option<Found<'a>> {
        self.type_in_package_where(name, package, prefer, true)
    }

    /// [`Self::type_in_package`], with the package's nested types only
    /// where `nested` says so.
    pub(super) fn type_in_package_where<'a>(
        &'a self,
        name: &str,
        package: Option<&str>,
        prefer: Language,
        nested: bool,
    ) -> Option<Found<'a>> {
        let declaring = |file: &'a FileView| {
            let declaration = self.declared_type(file, name)?;
            self.declared(file, declaration)
        };
        let in_package = |file: &&FileView| {
            package.is_none_or(|wanted| self.package(file).as_deref().unwrap_or("") == wanted)
        };
        // A package's members are its top-level types: `Tag` of the package
        // is `Tag`, not `Token.Tag`, whichever file is read first.
        let top_level = |file: &'a FileView| {
            file.tree
                .children
                .iter()
                .find(|node| {
                    is_type_declaration(node)
                        && node.child("name").is_some_and(|named| named.text == name)
                })
                .and_then(|declaration| self.declared(file, declaration))
        };
        if let Some(found) = self.every_file().filter(in_package).find_map(top_level) {
            return Some(found);
        }
        if !nested {
            return None;
        }
        // A library's top-level type before any nested one of the same
        // name: `java.util.ArrayList`, not `Arrays.ArrayList` because
        // `Arrays.java` happens to be read already.
        let candidates = self
            .libraries
            .as_ref()
            .map(|libraries| libraries.declaring(name))
            .unwrap_or_default();
        let library: Vec<&'a FileView> = self
            .library_files(candidates, package, prefer)
            .filter(in_package)
            .collect();
        if let Some(found) = library.iter().copied().find_map(top_level) {
            return Some(found);
        }
        if let Some(found) = self.every_file().filter(in_package).find_map(declaring) {
            return Some(found);
        }
        library.into_iter().find_map(declaring)
    }

    pub(super) fn declared<'a>(&self, file: &'a FileView, node: &'a Syn) -> Option<Found<'a>> {
        Some(Found {
            file,
            node,
            name: node.child("name")?,
            bindings: Bindings::new(),
        })
    }

    /// The supertypes of a declaration, resolved.
    pub(crate) fn supertypes<'a>(&'a self, of: &Found<'a>) -> Vec<Found<'a>> {
        let mut found = Vec::new();
        if of.node.kind == "object_creation_expression" {
            let created = of.node.child("type").map(type_of_node);
            if let Some(written) = created {
                found.extend(self.of_type(&written, of.file));
            }
            return found;
        }
        for list in of.node.children.iter().filter(|child| {
            matches!(
                child.kind.as_str(),
                "superclass" | "super_interfaces" | "extends_interfaces" | "interface_type_list"
            ) || (of.node.kind == "type_parameter" && child.kind == "type_bound")
        }) {
            // A type variable has the members of every bound:
            // `E extends Enum<E> & EnumIf<V>` reads `getVal()` of `EnumIf`.
            // Each type listed, whole: `Outer.Base<T>` is one supertype, not
            // `Outer`, `Base` and `T`.
            for named in outermost_types(list) {
                let written = substituted(type_of_node(named), &of.bindings);
                if let Some(supertype) = self.of_type(&written, of.file) {
                    found.push(supertype);
                }
            }
        }
        // Kotlin's `Throwable` is the JDK's: what the JDK class has beyond
        // what Kotlin declares (`stackTrace`, `initCause`) is a member too.
        if found.is_empty()
            && of.file.library
            && of.name.text == "Throwable"
            && self.package(of.file).as_deref() == Some("kotlin")
        {
            found.extend(self.type_named("java.lang.Throwable", of.file));
        }
        found
    }

    /// A member called `name` of a declaration or of anything above it,
    /// with the arguments a call passes it, and the file the call is written
    /// in, where there is a choice.
    pub fn member<'a>(
        &'a self,
        of: &Found<'a>,
        name: &str,
        call: Option<(&Syn, &FileView)>,
    ) -> Option<Found<'a>> {
        let mut candidates = Vec::new();
        self.members_named(of, name, &mut candidates, &mut 0);
        // Java calls a Kotlin property's accessors: `getRadius()` of
        // `val radius`, `isEmpty()` of `val isEmpty`, `setLabel(…)`.
        if candidates.is_empty()
            && call.is_some_and(|(_, from)| {
                interop::calls_property_accessors(from.language, of.file.language)
            })
        {
            for property in kotlin_properties_of_accessor(name) {
                let mut found = Vec::new();
                self.members_named(of, &property, &mut found, &mut 0);
                found.retain(|candidate| is_kotlin_property(candidate.node));
                if !found.is_empty() {
                    return found.into_iter().next();
                }
            }
        }
        // Java calls a Kotlin function by its `@JvmName("…")`.
        if candidates.is_empty()
            && call.is_some_and(|(_, from)| {
                interop::calls_property_accessors(from.language, of.file.language)
            })
        {
            self.members_where(of, Wanted::Every, &mut candidates, &mut 0);
            candidates.retain(|candidate| jvm_name_of(candidate.node).is_some_and(|written| written == name));
        }
        // Java calls the `componentN()` of a Kotlin data class: its N-th
        // primary constructor property.
        if candidates.is_empty()
            && let Some(place) = interop::component_number(name)
            && call.is_some_and(|(_, from)| {
                interop::calls_property_accessors(from.language, of.file.language)
            })
            && let Some(property) = data_class_property(of, place)
        {
            return Some(property);
        }
        // Kotlin reads what a class's companion object holds as the class's
        // own: `Circle.PI`, or `PI` inside `Circle`.
        if candidates.is_empty() && features(of.file.language).has_companion_objects() {
            for companion in of
                .node
                .child("body")
                .into_iter()
                .flat_map(|body| &body.children)
            {
                if companion.kind == "companion_object" {
                    let holder = Found {
                        node: companion,
                        ..of.clone()
                    };
                    self.members_named(&holder, name, &mut candidates, &mut 0);
                }
            }
        }
        // A call means a method, not a field of the same name.
        if call.is_some()
            && candidates
                .iter()
                .any(|candidate| is_callable(candidate.node))
        {
            candidates.retain(|candidate| is_callable(candidate.node));
        }
        if candidates.len() > 1
            && let Some((arguments, from)) = call
        {
            // The arguments are typed where the call is written, not where
            // the member is declared.
            if let Some(chosen) = self.overload(&candidates, Some(arguments), from) {
                return Some(chosen);
            }
        }
        candidates.into_iter().next()
    }

    /// Every member of this type and its supertypes called `name`,
    /// nearest first.
    /// The members called `name` that `of` itself declares.
    pub fn members_of_named<'a>(&'a self, of: &Found<'a>, name: &str, found: &mut Vec<Found<'a>>) {
        self.members_where(of, Wanted::Named(name), found, &mut 0);
        found.retain(|member| {
            path_to(&of.file.tree, member.node.start)
                .iter()
                .any(|node| std::ptr::eq(*node, of.node))
                && std::ptr::eq(member.file, of.file)
        });
    }

    pub(super) fn members_named<'a>(
        &'a self,
        of: &Found<'a>,
        name: &str,
        found: &mut Vec<Found<'a>>,
        depth: &mut usize,
    ) {
        self.members_where(of, Wanted::Named(name), found, depth);
    }

    /// Every member of this type and its supertypes that `wanted` asks
    /// for, nearest first.
    pub(super) fn members_where<'a>(
        &'a self,
        of: &Found<'a>,
        wanted: Wanted<'_>,
        found: &mut Vec<Found<'a>>,
        depth: &mut usize,
    ) {
        // How far up the supertypes go, not how many types were visited: a
        // class with two dozen interfaces (konsist's `KoFileDeclarationCore`)
        // has its members in the thirteenth.
        if *depth > 8 {
            return;
        }
        *depth += 1;
        for (member, identifier) in self.members_named_by(of.node, wanted) {
            // A type met by two paths (a diamond) is read once.
            if found.iter().any(|known| std::ptr::eq(known.node, member)) {
                continue;
            }
            found.push(Found {
                file: of.file,
                node: member,
                name: identifier,
                bindings: of.bindings.clone(),
            });
        }
        for supertype in self.supertypes(of) {
            self.members_where(&supertype, wanted, found, depth);
        }
        *depth -= 1;
    }

    /// The overload a call picks: the one with as many parameters as the
    /// call has arguments, and whose parameter types the arguments are —
    /// else the one whose parameter types the arguments' types extend
    /// (`println(Any?)` for a `String`).
    ///
    /// A candidate that `from` cannot call is chosen only where no candidate
    /// it can call takes the arguments.
    pub(super) fn overload<'a>(
        &'a self,
        candidates: &[Found<'a>],
        arguments: Option<&Syn>,
        from: &FileView,
    ) -> Option<Found<'a>> {
        let callable: Vec<Found<'a>> = candidates
            .iter()
            .filter(|candidate| self.callable_from(candidate, from))
            .cloned()
            .collect();
        if callable.is_empty() || callable.len() == candidates.len() {
            return self
                .overload_among(candidates, arguments, from)
                .map(|(chosen, _)| chosen);
        }
        let visible = self.overload_among(&callable, arguments, from);
        if let Some((chosen, true)) = visible {
            return Some(chosen);
        }
        match self.overload_among(candidates, arguments, from) {
            Some((chosen, true)) => Some(chosen),
            any => visible.or(any).map(|(chosen, _)| chosen),
        }
    }

    /// Whether the visibility of a member lets `from` call it: a private one
    /// only in its file, a package-private one only in its package.
    /// Kotlin spec, Declaration visibility: "private ... can only be accessed
    /// from the same scope"; compilers skip an inaccessible constructor when a
    /// visible applicable one exists (spec/overload-resolution.md, part 2).
    fn callable_from(&self, candidate: &Found<'_>, from: &FileView) -> bool {
        if candidate.file.uri == from.uri {
            return true;
        }
        if modifiers_say(candidate.node, "private") {
            return false;
        }
        if modifiers_say(candidate.node, "public") || modifiers_say(candidate.node, "protected") {
            return true;
        }
        let public = path_to(&candidate.file.tree, candidate.node.start)
            .into_iter()
            .rev()
            .find(|node| is_type_declaration(node) && !std::ptr::eq(*node, candidate.node))
            .is_none_or(|owner| features(candidate.file.language).public_by_default(owner));
        public || self.package(candidate.file) == self.package(from)
    }

    /// The overload of `candidates` a call picks, and whether its parameters
    /// take the arguments.
    fn overload_among<'a>(
        &'a self,
        candidates: &[Found<'a>],
        arguments: Option<&Syn>,
        from: &FileView,
    ) -> Option<(Found<'a>, bool)> {
        let passed = passed_arguments(arguments?, &from.tree);
        // `pass(actual = it)` is only an overload with a parameter `actual`.
        let named: Vec<&str> = passed
            .iter()
            .filter(|argument| argument.kind == "named_argument")
            .filter_map(|argument| Some(argument.child("key")?.text.as_str()))
            .collect();
        let naming: Vec<Found<'a>>;
        let candidates = if named.is_empty() {
            candidates
        } else {
            naming = candidates
                .iter()
                .filter(|candidate| {
                    let parameters = parameters_of(candidate.node);
                    named.iter().all(|name| {
                        parameters.iter().any(|parameter| {
                            parameter
                                .child("name")
                                .is_some_and(|written| written.text == *name)
                        })
                    })
                })
                .cloned()
                .collect();
            if naming.is_empty() { candidates } else { &naming }
        };
        // `f(*values)` is only an overload with a `vararg` parameter.
        let spreading: Vec<Found<'a>>;
        let candidates = if passed
            .iter()
            .any(|argument| argument.kind == "spread_expression")
        {
            spreading = candidates
                .iter()
                .filter(|candidate| is_variadic(candidate.node))
                .cloned()
                .collect();
            if spreading.is_empty() { candidates } else { &spreading }
        } else {
            candidates
        };
        // A vararg that is not last takes its arguments only in `spread`.
        let mut same_count: Vec<&Found<'a>> = candidates
            .iter()
            .filter(|candidate| {
                parameters_of(candidate.node).len() == passed.len()
                    && !vararg_not_last(candidate.node)
            })
            .collect();
        // Where Kotlin has no overload of that many parameters, one whose
        // other parameters have default values takes the call: `fail()` is
        // `fail(description: String? = null, cause: Throwable? = null)`.
        if same_count.is_empty() && features(from.language).has_default_arguments() {
            same_count = candidates
                .iter()
                .filter(|candidate| {
                    if vararg_not_last(candidate.node) {
                        return false;
                    }
                    let defaulted = defaulted_parameters(candidate.node);
                    defaulted.len() > passed.len()
                        && defaulted[passed.len()..].iter().all(|defaulted| *defaulted)
                })
                .collect();
            same_count.sort_by_key(|candidate| parameters_of(candidate.node).len());
        }
        // An overload that needs no vararg expansion goes first: phases 1
        // and 2 of JLS 15.12.2, and Kotlin's choice of the most specific.
        same_count.sort_by_key(|candidate| is_variadic(candidate.node));
        // Each argument is typed once, however many overloads there are.
        let given: Vec<std::cell::OnceCell<Option<Type>>> =
            passed.iter().map(|_| std::cell::OnceCell::new()).collect();
        let given_at = |index: usize| {
            given[index]
                .get_or_init(|| self.type_of_expression(passed[index], from))
                .as_ref()
        };
        let accepted: Vec<std::cell::OnceCell<Vec<String>>> =
            passed.iter().map(|_| std::cell::OnceCell::new()).collect();
        // Kotlin spec, Subtyping: a type parameter is a subtype of its upper
        // bounds, so its family comes from the bound (spec/overload-resolution.md, part 3).
        let accepted_at = |index: usize| {
            accepted[index].get_or_init(|| {
                let mut names = vec!["Any".to_owned(), "Object".to_owned()];
                let family = given_at(index)
                    .filter(|given| !is_primitive(&given.name))
                    .and_then(|given| self.members_holder(given, from, passed[index].start))
                    .map(|declaration| self.with_supertypes(&declaration))
                    .unwrap_or_default();
                names.extend(family.iter().map(|member| member.name.text.clone()));
                names
            })
        };
        let wanted = |candidate: &Found<'_>| -> Vec<Option<Type>> {
            parameters_of(candidate.node)
                .iter()
                .take(passed.len())
                .map(|parameter| parameter.child("type").map(type_of_node))
                .collect()
        };
        let exact = same_count.iter().find(|candidate| {
            wanted(candidate).iter().enumerate().all(|(index, wanted)| {
                match (wanted, given_at(index)) {
                    (Some(wanted), Some(given)) => {
                        wanted.name == given.name && wanted.dimensions == given.dimensions
                    }
                    _ => false,
                }
            })
        });
        // With `generic`, a parameter typed by a type parameter of the
        // function takes any argument within its bound.
        let wider =
            |generic: bool| {
                same_count.iter().find(|candidate| {
                    let variables = if generic {
                        super::typerules::type_parameter_bounds(candidate.node)
                    } else {
                        Vec::new()
                    };
                    wanted(candidate).iter().enumerate().all(|(index, wanted)| {
                        let Some(wanted) = wanted else {
                            return false;
                        };
                        // A lambda or a method reference is a functional
                        // interface: any interface fits it, a class does not.
                        if matches!(
                            passed[index].kind.as_str(),
                            "lambda_expression" | "method_reference"
                        ) {
                            return self.of_type(wanted, candidate.file).is_some_and(
                                |declaration| declaration.node.kind == "interface_declaration",
                            );
                        }
                        if wanted.dimensions == 0
                            && let Some((_, bound)) =
                                variables.iter().find(|(name, _)| *name == wanted.name)
                        {
                            return bound
                                .as_ref()
                                .is_none_or(|bound| accepted_at(index).contains(&bound.name));
                        }
                        let exactly = given_at(index).is_some_and(|given| {
                            given.name == wanted.name && given.dimensions == wanted.dimensions
                        });
                        // An array is wanted as an array of the same depth whose
                        // element type the given one's is or extends.
                        let array = wanted.dimensions > 0
                            && given_at(index).is_some_and(|given| {
                                given.dimensions == wanted.dimensions && !is_primitive(&given.name)
                            })
                            && accepted_at(index).contains(&wanted.name);
                        exactly
                            || array
                            || wanted.dimensions == 0 && accepted_at(index).contains(&wanted.name)
                    })
                })
            };
        // `format(String, Object...)` takes any number of arguments after
        // its fixed ones.
        let every: Vec<&Found<'a>> = candidates.iter().collect();
        let spread = || {
            let fitting: Vec<&&Found<'a>> = every
                .iter()
                .filter(|candidate| {
                    let parameters = parameters_of(candidate.node);
                    let Some(at) = vararg_index(candidate.node) else {
                        return false;
                    };
                    let last = parameters[at];
                    let fixed = at;
                    let not_last = vararg_not_last(candidate.node);
                    let defaulted = defaulted_parameters(candidate.node);
                    let named_as = |parameter: &Syn| {
                        parameter
                            .child("name")
                            .is_some_and(|name| named.contains(&name.text.as_str()))
                    };
                    let trailing_lambda = passed
                        .last()
                        .is_some_and(|argument| argument.kind == "annotated_lambda");
                    let positional = passed
                        .iter()
                        .filter(|argument| {
                            !matches!(argument.kind.as_str(), "named_argument" | "annotated_lambda")
                        })
                        .count();
                    // Kotlin: a spread `*array` goes only to the vararg, and
                    // each parameter after it is named, defaulted, or the
                    // trailing lambda's.
                    let after_fit = !not_last
                        || (passed.iter().take(fixed).all(|argument| {
                            argument.kind != "spread_expression"
                        }) && parameters[fixed + 1..]
                            .iter()
                            .enumerate()
                            .all(|(offset, parameter)| {
                                let index = fixed + 1 + offset;
                                named_as(parameter)
                                    || defaulted.get(index) == Some(&true)
                                    || (index == parameters.len() - 1 && trailing_lambda)
                            }));
                    let fixed_fit = (if not_last {
                        (0..fixed).all(|index| {
                            index < positional
                                || named_as(parameters[index])
                                || defaulted.get(index) == Some(&true)
                        })
                    } else {
                        passed.len() >= fixed
                    }) && after_fit
                        && wanted(candidate).iter().take(fixed).enumerate().all(
                            |(index, wanted)| {
                                let Some(wanted) = wanted else {
                                    return false;
                                };
                                given_at(index).is_none_or(|given| given.name == wanted.name)
                                    || accepted_at(index).contains(&wanted.name)
                            },
                        );
                    // What is passed for the varargs is of their element type,
                    // or is their array itself. Named and trailing-lambda
                    // arguments are not varargs when parameters follow.
                    let element = spread_element_type(last);
                    let rest_end = if not_last {
                        passed
                            .iter()
                            .enumerate()
                            .skip(fixed)
                            .find(|(_, argument)| {
                                matches!(argument.kind.as_str(), "named_argument" | "annotated_lambda")
                            })
                            .map_or(passed.len(), |(index, _)| index)
                    } else {
                        passed.len()
                    };
                    let rest_fit = (fixed..rest_end).all(|index| {
                        let (Some(element), Some(given)) = (element.as_ref(), given_at(index))
                        else {
                            return true;
                        };
                        if given.dimensions == element.dimensions + 1 {
                            return given.name == element.name
                                || accepted_at(index).contains(&element.name);
                        }
                        let primitive_given = is_primitive(&given.name) && given.dimensions == 0;
                        if primitive_given {
                            // A primitive goes to a primitive or, boxed, to `Object`.
                            // A type variable (`T... values`) takes it boxed too.
                            return is_primitive(&element.name)
                                || element.name.len() == 1
                                || matches!(
                                    element.name.as_str(),
                                    "Object" | "Number" | "Comparable" | "Serializable"
                                );
                        }
                        given.dimensions == element.dimensions
                            && (given.name == element.name
                                || accepted_at(index).contains(&element.name)
                                || element.name.len() == 1)
                    });
                    fixed_fit && rest_fit
                })
                .collect();
            // The most specific: the one fixing the most parameters.
            let most = fitting
                .iter()
                .map(|candidate| parameters_of(candidate.node).len())
                .max()?;
            fitting
                .into_iter()
                .find(|candidate| parameters_of(candidate.node).len() == most)
        };
        // A Kotlin argument whose type the sources do not give (`listOf(…)`)
        // refutes no overload: the one with as many parameters as arguments
        // goes before one that spreads its last parameter, as the Kotlin
        // compiler prefers a call that needs no vararg expansion.
        let unrefuted = || {
            if !features(from.language).prefers_overload_without_vararg_expansion() {
                return None;
            }
            same_count.iter().find(|candidate| {
                wanted(candidate).iter().enumerate().all(|(index, wanted)| {
                    match (wanted, given_at(index)) {
                        (Some(wanted), Some(given)) => {
                            wanted.name == given.name || accepted_at(index).contains(&wanted.name)
                        }
                        (_, None) => true,
                        (None, Some(_)) => false,
                    }
                })
            })
        };
        // A generic overload of as many parameters also goes before one that
        // spreads: `listOfNotNull(element: T?)` for one argument.
        let fits = exact
            .or_else(|| wider(false))
            .or_else(unrefuted)
            .or_else(|| wider(true).filter(|candidate| !is_variadic(candidate.node)))
            .or_else(spread);
        // Short of a fit, an overload taking as many arguments as are
        // passed, before one that cannot take them.
        let chosen = fits.or_else(|| same_count.first())?;
        Some(((*chosen).clone(), fits.is_some()))
    }
}

/// Whether a parameter takes the rest of the arguments: in Kotlin any
/// position (`vararg names: String` before `flag: Boolean`), in Java the last.
fn is_variadic(declaration: &Syn) -> bool {
    vararg_index(declaration).is_some()
}

/// The position of the parameter that takes the rest of the arguments.
pub(super) fn vararg_index(declaration: &Syn) -> Option<usize> {
    parameters_of(declaration)
        .iter()
        .position(|parameter| parameter.kind == "spread_parameter")
}

/// The index of the parameter that the argument at `index` fills. Kotlin: a
/// named argument fills the parameter it names, a trailing lambda the last
/// one, and a `vararg` takes the arguments from its position on.
pub(super) fn argument_parameter(
    parameters: &[&Syn],
    argument: &Syn,
    index: usize,
) -> Option<usize> {
    let last = parameters.len().saturating_sub(1);
    if argument.kind == "named_argument" {
        let key = argument.child("key")?;
        return parameters.iter().position(|parameter| {
            parameter.child("name").is_some_and(|name| name.text == key.text)
        });
    }
    let vararg = parameters
        .iter()
        .position(|parameter| parameter.kind == "spread_parameter");
    match vararg {
        Some(at) if at < last && argument.kind == "annotated_lambda" => Some(last),
        Some(at) if at < last => Some(index.min(at)),
        // The arguments past the last parameter go to its varargs.
        _ => Some(index.min(last)),
    }
}

/// Whether the vararg is followed by more parameters. Kotlin spec,
/// Function declaration: the parameters after a `vararg` take their
/// arguments by name, by a default value, or by a trailing lambda.
pub(super) fn vararg_not_last(declaration: &Syn) -> bool {
    vararg_index(declaration).is_some_and(|at| at + 1 < parameters_of(declaration).len())
}

/// What a call passes: the arguments in its parentheses, then a lambda
/// written after them (`assert("x", expected) { … }` passes three).
pub(super) fn passed_arguments<'a>(arguments: &'a Syn, tree: &'a Syn) -> Vec<&'a Syn> {
    let mut passed: Vec<&Syn> = arguments
        .children
        .iter()
        .filter(|child| !matches!(child.kind.as_str(), "(" | ")" | ","))
        .collect();
    let call = path_to(tree, arguments.start).into_iter().rev().find(|node| {
        node.children
            .iter()
            .any(|child| std::ptr::eq(child, arguments))
    });
    if let Some(call) = call {
        passed.extend(
            call.children
                .iter()
                .filter(|child| child.kind == "annotated_lambda"),
        );
    }
    passed
}

/// The `place`-th (from 1) primary constructor property of a Kotlin
/// `data class`, which `component<place>()` returns.
pub(super) fn data_class_property<'a>(of: &Found<'a>, place: usize) -> Option<Found<'a>> {
    let data = of
        .node
        .first("modifiers")
        .is_some_and(|modifiers| modifiers.text.split_whitespace().any(|word| word == "data"));
    if !data {
        return None;
    }
    let member = of
        .node
        .child("parameters")?
        .children
        .iter()
        .filter(|child| child.kind == "formal_parameter" && is_kotlin_property(child))
        .nth(place - 1)?;
    if member
        .first("modifiers")
        .is_some_and(|modifiers| modifiers.text.split_whitespace().any(|word| word == "private"))
    {
        return None;
    }
    Some(Found {
        file: of.file,
        node: member,
        name: member.child("name")?,
        bindings: of.bindings.clone(),
    })
}
