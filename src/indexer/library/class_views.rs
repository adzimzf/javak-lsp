//! The class view of a library file
//! ([`crate::dependency_sync::class_view`]): made from the class files of
//! the file's binary jar when first asked, written to the cache so a client
//! can open it.

use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use dashmap::mapref::entry::Entry;
use tower_lsp::lsp_types::Url;

use super::{Libraries, LibraryFile};
use crate::classfile::{self, ClassFile};
use crate::dependency_sync::class_view::{Place, render};
use crate::editorconfig::DEFAULT_INDENT_SIZE;

/// The file that marks a folder of the cache as one of class views: by its
/// name alone such a folder reads as one of extracted sources. It is on disk,
/// so a view a client kept open is known after a restart.
const MARKER: &str = ".class-view";

/// A class view on disk. The text is not kept.
#[derive(Debug)]
pub struct ClassViewFile {
    pub path: PathBuf,
    /// Where each declared name is in the file.
    pub(crate) places: Vec<Place>,
}

impl Libraries {
    /// The class view of `file` indented by `indent_size`, made once.
    /// `None` where its jar needs none ([`Self::class_view_jar`]), where it
    /// is not a Java source, where the binary jar lacks its class, or where a
    /// jar or the cache fails.
    pub fn class_view(&self, file: &LibraryFile, indent_size: usize) -> Option<Arc<ClassViewFile>> {
        let binary = self.class_view_jar(&file.jar)?;
        let top = file.entry.strip_suffix(".java")?;
        match self.class_view_files.entry((file.clone(), indent_size)) {
            Entry::Occupied(made) => Some(made.get().clone()),
            Entry::Vacant(vacant) => {
                let view = render(&classes_of(&binary, top)?, top, indent_size)?;
                // Each indent size has its own folder; the default one keeps
                // the plain fingerprint.
                let variant = (indent_size as u64).wrapping_sub(DEFAULT_INDENT_SIZE as u64);
                let path = self.path_below(&binary, "-sources", variant, &file.entry)?;
                let marker = self.path_below(&binary, "-sources", variant, MARKER)?;
                if let Err(error) = write(&marker, "").and_then(|()| write(&path, &view.text)) {
                    log::warn!("libraries: cannot write {}: {error}", path.display());
                    return None;
                }
                let made = Arc::new(ClassViewFile {
                    path,
                    places: view.places,
                });
                vacant.insert(made.clone());
                Some(made)
            }
        }
    }

    /// Whether `uri` is a class view. It shows a library's class again, so it
    /// is no file of the workspace.
    pub fn is_class_view(&self, uri: &Url) -> bool {
        uri.to_file_path().is_ok_and(|path| {
            path.strip_prefix(&self.extracted)
                .ok()
                .and_then(|below| below.components().next())
                .is_some_and(|folder| self.extracted.join(folder).join(MARKER).is_file())
        })
    }
}

#[cfg(test)]
impl Libraries {
    /// Index `sources` and, for each `(binary, sources)` pair, what the
    /// binary jar has and its sources lack (all of it when there are none),
    /// as a project import does. The missing part is written as stubs in
    /// this process (no decompiler), mounted after the sources, and each
    /// stubs jar gets a class view of its binary. Returns how many type
    /// declarations were listed.
    pub(crate) fn replace_with_binaries(
        &self,
        sources: &[PathBuf],
        pairs: &[(PathBuf, Option<PathBuf>)],
    ) -> Result<usize, String> {
        let mut all: Vec<PathBuf> = sources.to_vec();
        all.extend(pairs.iter().filter_map(|(_, own)| own.clone()));
        let mut views = HashMap::new();
        let stubs_directory = self.extracted.join("stubs");
        for (binary, own) in pairs {
            let dependency = crate::dependency_sync::ResolvedDependency {
                coordinate: String::new(),
                jar: Some(binary.clone()),
                sources: own.clone(),
                decompiled: None,
                test_only_in: Vec::new(),
            };
            let Some(missing) = crate::dependency_sync::decompile::missing_sources(&dependency)
            else {
                continue;
            };
            let stubs = crate::dependency_sync::decompile::write_stubs_of(
                binary,
                &missing,
                &stubs_directory,
            )?
            .ok_or_else(|| format!("{} has a Kotlin class: no stubs", binary.display()))?;
            views.insert(stubs.clone(), binary.clone());
            all.push(stubs);
        }
        self.set_class_views(views);
        Ok(self.replace(&all))
    }
}

/// The top-level class `top` (internal name) of `jar` and the classes whose
/// names it starts with a `$`: no other entry is read.
fn classes_of(jar: &Path, top: &str) -> Option<HashMap<String, ClassFile>> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(jar).ok()?).ok()?;
    let entries: Vec<String> = archive
        .file_names()
        .filter(|name| {
            name.strip_suffix(".class")
                .and_then(|class| class.strip_prefix(top))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('$'))
        })
        .map(str::to_owned)
        .collect();
    let mut classes = HashMap::with_capacity(entries.len());
    let mut bytes = Vec::new();
    for entry in entries {
        bytes.clear();
        archive.by_name(&entry).ok()?.read_to_end(&mut bytes).ok()?;
        let class = classfile::parse_with_type_annotations(&bytes).ok()?;
        classes.insert(class.name.clone(), class);
    }
    Some(classes)
}

fn write(path: &Path, text: &str) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
    }
    std::fs::write(path, text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dependency_sync::class_view::Member;
    use crate::dependency_sync::stubs::tests::compiled;
    use crate::indexer::library::jar_fingerprint;
    use crate::indexer::library::tests::jar_named;
    use crate::language::Language;

    fn file(jar: &Path, entry: &str) -> LibraryFile {
        LibraryFile {
            jar: jar.to_path_buf(),
            entry: entry.to_owned(),
            language: Language::Java,
            package: "p".to_owned(),
            rank: 2,
        }
    }

    /// An index of a mounted sources jar that needs a class view, and the
    /// binary jar; `None` where there is no `javac`.
    fn libraries(directory: &Path) -> Option<(Libraries, PathBuf, PathBuf)> {
        let binary = compiled(
            directory,
            &[
                (
                    "p/Box.java",
                    "package p; public class Box { public static class Lid {} }",
                ),
                ("p/Boxes.java", "package p; public class Boxes {}"),
            ],
            &["--release", "17"],
        )?;
        let mounted = jar_named(directory, "lib-sources.jar", &[]);
        let libraries = Libraries::extracting_into(directory.join("sources"));
        libraries.set_class_views(HashMap::from([(mounted.clone(), binary.clone())]));
        Some((libraries, mounted, binary))
    }

    #[test]
    fn a_class_view_is_written_once_with_its_places() {
        let directory = tempfile::tempdir().unwrap();
        let Some((libraries, mounted, binary)) = libraries(directory.path()) else {
            return;
        };
        let file = file(&mounted, "p/Box.java");
        let made = libraries.class_view(&file, 4).unwrap();
        let folder = format!("lib-sources-{:016x}", jar_fingerprint(&binary).unwrap());
        let expected = directory.path().join("sources").join(folder);
        assert_eq!(made.path, expected.join("p/Box.java"));
        let text = std::fs::read_to_string(&made.path).unwrap();
        assert!(text.contains("public class Box {"));
        assert!(text.contains("public static class Lid {"));
        assert!(
            made.places
                .iter()
                .any(|place| place.class == ["Lid"] && place.member == Member::Class)
        );
        let again = libraries.class_view(&file, 4).unwrap();
        assert!(Arc::ptr_eq(&made, &again));
        let narrow = libraries.class_view(&file, 2).unwrap();
        assert_ne!(narrow.path, made.path);
        let text = std::fs::read_to_string(&narrow.path).unwrap();
        assert!(text.contains("\n  public static class Lid {"));
        libraries.replace(std::slice::from_ref(&mounted));
        assert!(!Arc::ptr_eq(
            &made,
            &libraries.class_view(&file, 4).unwrap()
        ));
    }

    #[test]
    fn a_view_is_told_from_extracted_sources_and_workspace_files() {
        let directory = tempfile::tempdir().unwrap();
        let Some((libraries, mounted, _)) = libraries(directory.path()) else {
            return;
        };
        let file = file(&mounted, "p/Box.java");
        let made = libraries.class_view(&file, 4).unwrap();
        let narrow = libraries.class_view(&file, 2).unwrap();
        let narrow = Url::from_file_path(&narrow.path).unwrap();
        assert!(libraries.is_class_view(&narrow));
        let view = Url::from_file_path(&made.path).unwrap();
        assert!(libraries.is_class_view(&view));
        // A new process has made no view yet.
        let restarted = Libraries::extracting_into(directory.path().join("sources"));
        assert!(restarted.is_class_view(&view));
        assert!(restarted.is_class_view(&narrow));
        libraries.extract(&file, "package p;");
        assert!(!libraries.is_class_view(&libraries.uri_of(&file).unwrap()));
        let workspace = Url::from_file_path(directory.path().join("p/Box.java")).unwrap();
        assert!(!libraries.is_class_view(&workspace));
        let other = Url::parse("untitled:Box.java").unwrap();
        assert!(!libraries.is_class_view(&other));
    }

    #[test]
    fn only_the_classes_of_the_top_class_are_read() {
        let directory = tempfile::tempdir().unwrap();
        let Some((_, _, binary)) = libraries(directory.path()) else {
            return;
        };
        let mut names: Vec<String> = classes_of(&binary, "p/Box").unwrap().into_keys().collect();
        names.sort();
        assert_eq!(names, ["p/Box", "p/Box$Lid"]);
    }

    /// A binary jar with two packages, `p` and `q`; `None` without `javac`.
    fn binary_pair(directory: &Path) -> Option<PathBuf> {
        compiled(
            directory,
            &[
                (
                    "p/Box.java",
                    "package p; public class Box { public static class Lid {} }",
                ),
                ("q/Other.java", "package q; public class Other {}"),
            ],
            &["--release", "17"],
        )
    }

    /// The stubs jar written below `directory`, if one was.
    fn stubs_jar(directory: &Path) -> Option<PathBuf> {
        std::fs::read_dir(directory.join("sources").join("stubs"))
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .find(|path| path.extension().is_some_and(|extension| extension == "jar"))
    }

    #[test]
    fn a_jar_without_sources_gets_a_view_of_its_stubs() {
        let directory = tempfile::tempdir().unwrap();
        let Some(binary) = binary_pair(directory.path()) else {
            return;
        };
        let libraries = Libraries::extracting_into(directory.path().join("sources"));
        let listed = libraries
            .replace_with_binaries(&[], &[(binary.clone(), None)])
            .unwrap();
        assert!(listed > 0);
        let stubs = stubs_jar(directory.path()).unwrap();
        assert_eq!(libraries.class_view_jar(&stubs), Some(binary));
        assert!(
            libraries
                .class_view(&file(&stubs, "p/Box.java"), 4)
                .is_some()
        );
    }

    #[test]
    fn a_sources_jar_lacking_a_package_gets_a_view_for_that_package() {
        let directory = tempfile::tempdir().unwrap();
        let Some(binary) = binary_pair(directory.path()) else {
            return;
        };
        let sources = jar_named(
            directory.path(),
            "lib-sources.jar",
            &[("p/Box.java", "package p; public class Box {}")],
        );
        let libraries = Libraries::extracting_into(directory.path().join("sources"));
        libraries
            .replace_with_binaries(
                std::slice::from_ref(&sources),
                &[(binary.clone(), Some(sources.clone()))],
            )
            .unwrap();
        let stubs = stubs_jar(directory.path()).unwrap();
        assert_eq!(libraries.class_view_jar(&stubs), Some(binary));
        // The package the sources have gets no view: a class with source is
        // read from it.
        assert!(libraries.class_view(&file(&sources, "p/Box.java"), 4).is_none());
        assert!(
            libraries
                .class_view(&file(&stubs, "q/Other.java"), 4)
                .is_some()
        );
    }

    #[test]
    fn a_complete_sources_jar_gets_no_view() {
        let directory = tempfile::tempdir().unwrap();
        let Some(binary) = binary_pair(directory.path()) else {
            return;
        };
        let sources = jar_named(
            directory.path(),
            "lib-sources.jar",
            &[
                ("p/Box.java", "package p; public class Box {}"),
                ("q/Other.java", "package q; public class Other {}"),
            ],
        );
        let libraries = Libraries::extracting_into(directory.path().join("sources"));
        libraries
            .replace_with_binaries(
                std::slice::from_ref(&sources),
                &[(binary, Some(sources.clone()))],
            )
            .unwrap();
        assert!(stubs_jar(directory.path()).is_none());
        assert_eq!(libraries.class_view_jar(&sources), None);
    }

    #[test]
    fn some_files_have_no_class_view() {
        let directory = tempfile::tempdir().unwrap();
        let Some((libraries, mounted, _)) = libraries(directory.path()) else {
            return;
        };
        assert!(
            libraries
                .class_view(&file(&mounted, "p/Box.kt"), 4)
                .is_none()
        );
        assert!(
            libraries
                .class_view(&file(&mounted, "p/Gone.java"), 4)
                .is_none()
        );
        let other = directory.path().join("other-sources.jar");
        assert!(
            libraries
                .class_view(&file(&other, "p/Box.java"), 4)
                .is_none()
        );
        let unread = directory.path().join("unread-sources.jar");
        let absent = directory.path().join("absent.jar");
        libraries.set_class_views(HashMap::from([(unread.clone(), absent)]));
        assert!(
            libraries
                .class_view(&file(&unread, "p/Box.java"), 4)
                .is_none()
        );
    }
}
