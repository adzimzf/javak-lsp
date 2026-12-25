//! What a declaration's Javadoc names, looked up from the declaration, and the JDK types it links.

use super::*;

/// What a declaration's Javadoc names, looked up from the declaration.
pub(super) struct Linker<'a, 'b> {
    pub(super) snapshot: &'a Snapshot,
    pub(super) from: &'b Found<'b>,
}

impl Linker<'_, '_> {
    /// The declaration `target` (`#area()`, `Shape#area`, `String`) names.
    pub(super) fn named(&self, target: &str) -> Option<Found<'_>> {
        self.named_in(target).map(|(_, found)| found)
    }

    /// Like `named`, with the type the target is written against (`Set` in
    /// `Set#stream`), which is not the declaring one for an inherited member.
    pub(super) fn named_in(&self, target: &str) -> Option<(Found<'_>, Found<'_>)> {
        let (type_name, member) = target.split_once('#').unwrap_or((target, ""));
        let owner = if type_name.is_empty() {
            if is_type_declaration(self.from.node) {
                self.snapshot.declared(self.from.file, self.from.node)?
            } else {
                self.snapshot
                    .enclosing(self.from.file, self.from.node.start)?
            }
        } else {
            self.snapshot.type_named(type_name, self.from.file)?
        };
        if member.is_empty() {
            return Some((owner.clone(), owner));
        }
        let name = member.split('(').next().unwrap_or(member).trim();
        let Some((_, written)) = member.split_once('(') else {
            let found = self.snapshot.member(&owner, name, None)?;
            return Some((owner, found));
        };
        let mut candidates = Vec::new();
        self.snapshot
            .members_named(&owner, name, &mut candidates, &mut 0);
        candidates.retain(|candidate| is_callable(candidate.node));
        let chosen = self.snapshot.overload_written(&candidates, written);
        (!candidates.is_empty()).then(|| (owner, candidates.swap_remove(chosen)))
    }

    /// What a link to a library declaration goes to: the type named in the
    /// link when the member is inherited (`Set#stream` is `Set`'s file, not
    /// `Collection`'s), as jdtls does. A member written without a type
    /// (`#getCause()`) is the declaring type's, inherited or not.
    pub(super) fn linked(&self, target: &str) -> Option<Found<'_>> {
        let (owner, found) = self.named_in(target)?;
        let written = !target.split('#').next().unwrap_or_default().is_empty();
        Some(
            if written && found.file.library && found.file.uri != owner.file.uri {
                owner
            } else {
                found
            },
        )
    }
}

impl Snapshot {
    /// The index of the overload `candidates` hold that `padding(int, int)`
    /// names (`written` is what follows its `(`): the one taking these
    /// types, else the first with that many parameters, else the first.
    pub(crate) fn overload_written(&self, candidates: &[Found<'_>], written: &str) -> usize {
        let arguments: Vec<String> = written
            .trim_end_matches(')')
            .split(',')
            .map(|argument| {
                let argument = argument.split('<').next().unwrap_or_default().trim();
                let dimensions = argument.matches("[]").count();
                let raw = argument
                    .trim_end_matches("[]")
                    .trim_end_matches("...")
                    .trim();
                let spread = if argument.ends_with("...") { "..." } else { "" };
                format!(
                    "{}{}{spread}",
                    raw.rsplit('.').next().unwrap_or(raw),
                    "[]".repeat(dimensions)
                )
            })
            .filter(|argument| !argument.is_empty())
            .collect();
        // Only a method or constructor takes arguments: a field of the same
        // name has none to compare.
        let callable = || {
            candidates
                .iter()
                .enumerate()
                .filter(|(_, candidate)| is_callable(candidate.node))
        };
        callable()
            .find(|(_, candidate)| self.erased_parameter_types(candidate) == arguments)
            .or_else(|| callable().find(|(_, candidate)| parameters_of(candidate.node).len() == arguments.len()))
            .map(|(at, _)| at)
            .unwrap_or(0)
    }
}

impl crate::feature::javadoc::Resolve for Linker<'_, '_> {
    fn link(&self, target: &str) -> Option<String> {
        let Some(found) = self.linked(target) else {
            // The JDK's javadoc names only what the JDK has, all of which a
            // full JDK holds even where these sources leave it out.
            return self.in_the_jdk(target);
        };
        // A declaration of a library has no line to go to: jdtls names the
        // file.
        Some(if found.file.library {
            found.file.uri.to_string()
        } else {
            format!("{}#{}", found.file.uri, found.name.start.line + 1)
        })
    }

    fn link_length(&self, target: &str) -> Option<usize> {
        let project = self.snapshot.project.as_ref()?;
        let found = self.linked(target)?;
        if !found.file.library {
            return None;
        }
        let module = crate::feature::inlay::jdk_module(&found.file.uri)?;
        let libraries = self.snapshot.libraries()?;
        let home = libraries.jdk_home()?;
        let version = libraries.jdk_version()?;
        let major: u32 = version.split('.').next()?.parse().ok()?;
        let package = self.snapshot.package(found.file)?;
        let source_file = found.file.uri.path_segments()?.next_back()?.to_owned();
        // The class file of the type declaring it, `Outer$Inner.class` for
        // a nested type; none for a local or anonymous class.
        let mut names: Vec<&str> = Vec::new();
        let mut in_code = false;
        for node in path_to(&found.file.tree, found.name.start) {
            if is_anonymous_class(node) || (is_type_declaration(node) && in_code) {
                return None;
            }
            if is_type_declaration(node) {
                names.push(&node.child("name")?.text);
            }
            in_code |= node.kind == "block";
        }
        if names.is_empty() {
            return None;
        }
        let link = crate::feature::javadoc::jdtls_jdk_link(
            &project.name,
            project.maven,
            home.to_str()?,
            major,
            &module,
            &package,
            &source_file,
            &format!("{}.class", names.join("$")),
            found.name.start.line + 1,
        )?;
        Some(link.chars().count())
    }

    fn doc_root(&self) -> Option<String> {
        crate::feature::inlay::jdk_module(&self.from.file.uri)?;
        let version = self.snapshot.libraries()?.jdk_version()?;
        let mut parts = version.split('.');
        let major = match parts.next()? {
            // Java 8 and before are 1.8.
            "1" => parts.next()?,
            major => major,
        };
        Some(format!(
            "https://docs.oracle.com/en/java/javase/{major}/docs/api"
        ))
    }

    fn value(&self, target: &str) -> Option<(String, String)> {
        let found = self.named(target)?;
        let declarator = found.node.all("variable_declarator").find(|declarator| {
            declarator
                .child("name")
                .is_some_and(|named| named.text == found.name.text)
        })?;
        let value = declarator.child("value")?;
        let at = if found.file.library {
            found.file.uri.to_string()
        } else {
            format!("{}#{}", found.file.uri, found.name.start.line + 1)
        };
        Some((value.text.clone(), at))
    }
}

/// The types of `java.lang`, which every file sees without an import, sorted.
const JAVA_LANG: &[&str] = &[
    "AbstractMethodError",
    "AbstractStringBuilder",
    "Appendable",
    "ApplicationShutdownHooks",
    "ArithmeticException",
    "ArrayIndexOutOfBoundsException",
    "ArrayStoreException",
    "AssertionError",
    "AssertionStatusDirectives",
    "AutoCloseable",
    "Boolean",
    "BootstrapMethodError",
    "Byte",
    "Character",
    "CharacterData",
    "CharacterData00",
    "CharacterData01",
    "CharacterData02",
    "CharacterData03",
    "CharacterData0E",
    "CharacterDataLatin1",
    "CharacterDataPrivateUse",
    "CharacterDataUndefined",
    "CharacterName",
    "CharSequence",
    "Class",
    "ClassCastException",
    "ClassCircularityError",
    "ClassFormatError",
    "ClassLoader",
    "ClassNotFoundException",
    "ClassValue",
    "Cloneable",
    "CloneNotSupportedException",
    "Comparable",
    "Compiler",
    "ConditionalSpecialCasing",
    "Deprecated",
    "Double",
    "Enum",
    "EnumConstantNotPresentException",
    "Error",
    "Exception",
    "ExceptionInInitializerError",
    "FdLibm",
    "Float",
    "FunctionalInterface",
    "IllegalAccessError",
    "IllegalAccessException",
    "IllegalArgumentException",
    "IllegalCallerException",
    "IllegalMonitorStateException",
    "IllegalStateException",
    "IllegalThreadStateException",
    "IncompatibleClassChangeError",
    "IndexOutOfBoundsException",
    "InheritableThreadLocal",
    "InstantiationError",
    "InstantiationException",
    "Integer",
    "InternalError",
    "InterruptedException",
    "Iterable",
    "LayerInstantiationException",
    "LinkageError",
    "LiveStackFrame",
    "LiveStackFrameInfo",
    "Long",
    "Math",
    "Module",
    "ModuleLayer",
    "NamedPackage",
    "NegativeArraySizeException",
    "NoClassDefFoundError",
    "NoSuchFieldError",
    "NoSuchFieldException",
    "NoSuchMethodError",
    "NoSuchMethodException",
    "NullPointerException",
    "Number",
    "NumberFormatException",
    "Object",
    "OutOfMemoryError",
    "Override",
    "Package",
    "Process",
    "ProcessBuilder",
    "ProcessEnvironment",
    "ProcessHandle",
    "ProcessHandleImpl",
    "ProcessImpl",
    "PublicMethods",
    "Readable",
    "Record",
    "ReflectiveOperationException",
    "Runnable",
    "Runtime",
    "RuntimeException",
    "RuntimePermission",
    "SafeVarargs",
    "SecurityException",
    "SecurityManager",
    "Short",
    "Shutdown",
    "StackFrameInfo",
    "StackOverflowError",
    "StackStreamFactory",
    "StackTraceElement",
    "StackWalker",
    "StrictMath",
    "String",
    "StringBuffer",
    "StringBuilder",
    "StringCoding",
    "StringConcatHelper",
    "StringIndexOutOfBoundsException",
    "StringLatin1",
    "StringUTF16",
    "SuppressWarnings",
    "System",
    "Terminator",
    "Thread",
    "ThreadDeath",
    "ThreadGroup",
    "ThreadLocal",
    "Throwable",
    "TypeNotPresentException",
    "UnknownError",
    "UnsatisfiedLinkError",
    "UnsupportedClassVersionError",
    "UnsupportedOperationException",
    "VerifyError",
    "VersionProps",
    "VirtualMachineError",
    "Void",
    "WeakPairMap",
];

impl Linker<'_, '_> {
    /// Where the JDK type `target` names is, for a comment of the JDK: in
    /// the package it is written with (`java.net.URL`), imported from, or
    /// else the comment's own, in the module of the comment's file.
    pub(super) fn in_the_jdk(&self, target: &str) -> Option<String> {
        let file = self.from.file;
        if !file.library
            || target.trim_start_matches('#').is_empty()
            || target.starts_with('<')
            || target.starts_with('"')
        {
            return None;
        }
        crate::feature::inlay::jdk_module(&file.uri)?;
        let named = target.split('#').next().unwrap_or_default();
        let named = named
            .split(['(', '<', '['])
            .next()
            .unwrap_or_default()
            .trim();
        // The same file: `#area()`.
        if named.is_empty() {
            return Some(file.uri.to_string());
        }
        let mut parts = named.split('.');
        let mut package: Vec<&str> = Vec::new();
        let mut type_name = None;
        for part in parts.by_ref() {
            if part.starts_with(|character: char| character.is_ascii_uppercase()) {
                type_name = Some(part);
                break;
            }
            package.push(part);
        }
        let type_name = type_name?;
        let package = if package.is_empty() {
            let imported = file.text.lines().find_map(|line| {
                let name = line
                    .trim()
                    .strip_prefix("import ")?
                    .strip_suffix(';')?
                    .trim();
                name.strip_suffix(&format!(".{type_name}"))
                    .map(str::to_owned)
            });
            // Neither written nor imported: the comment's own package when
            // it holds the type, else `java.lang`, which every file sees.
            // A name neither written nor imported is `java.lang`'s where
            // that has it, else the comment's own package.
            let own = self.snapshot.package(file);
            imported
                .or_else(|| {
                    JAVA_LANG
                        .binary_search(&type_name)
                        .is_ok()
                        .then(|| "java.lang".to_owned())
                })
                .or(own)
                .or_else(|| Some("java.lang".to_owned()))?
        } else {
            package.join(".")
        };
        let mut uri = file.uri.clone();
        let mut path: Vec<String> = Vec::new();
        for segment in file.uri.path_segments()? {
            path.push(segment.to_owned());
            if crate::feature::inlay::jdk_module(&file.uri).as_deref() == Some(segment) {
                break;
            }
        }
        path.extend(package.split('.').map(str::to_owned));
        path.push(format!("{type_name}.java"));
        uri.set_path(&path.join("/"));
        Some(uri.to_string())
    }
}
