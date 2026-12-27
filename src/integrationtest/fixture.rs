//! The source of an integration case: a few files and one cursor, written
//! as a single string.
//!
//! ```text
//! //- /com/demo/Greeter.java
//! package com.demo;
//! class Greeter { String greet() { return ""; } }
//! //- /com/demo/Main.java
//! package com.demo;
//! class Main { void run(Greeter greeter) { greeter.gr$0eet(); } }
//! ```
//!
//! A `//- /path` line starts a file; `$0` marks where the request is asked
//! and is removed from the text. A fixture has exactly one `$0`.
//!
//! A source file is opened in the editor unless its header ends in
//! `(not open)`: then, like a build file, it is only on disk, where the
//! server has to find it the way it finds the rest of a project.
//!
//! ```text
//! //- /com/demo/Greeter.java (not open)
//! ```
//!
//! A `$1` after the `$0` makes the two a selection: the range a code action
//! or a range formatting is asked for. Without one the range is empty.
//!
//! A `//- jdk: <major>` line before the first file picks the JDK the case
//! is read against (`src/integrationtest/jdk/<major>`); without one it is
//! [`DEFAULT_JDK`], the JDK the jdtls answers were recorded with.
//!
//! ```text
//! //- jdk: 17
//! //- /com/demo/Main.java
//! ```
//!
//! A `//- source-level: 8` line (before the first file, after any `jdk:`
//! line) makes the project's `pom.xml` say `maven.compiler.source` and
//! `target` 8 instead of [`DEFAULT_SOURCE_LEVEL`]. A server reads that
//! level when it imports the project, so a case that declares one is asked
//! of a server of its own, started on that project: jdtls
//! ([`super::compat`]) in a fresh project, this crate's in a fresh
//! workspace ([`super::server`]). Only such a case pays for a server of
//! its own; every other one shares the default project's.
//!
//! ```text
//! //- source-level: 8
//! //- /com/demo/Main.java
//! ```
//!
//! A `//- library: <name>` line (before the first file, after any `jdk:` or
//! `source-level:` line; one line per library) puts a pinned third-party
//! library on the project's classpath, for the Kotlin LSP when it is
//! recorded and for this crate's server when it replays
//! ([`super::library`]). `<name>` is a `[library.<name>]` section of
//! `versions.toml`, which is also the artifact id; a library's own
//! dependencies are not added, so a case names each jar it needs.
//!
//! ```text
//! //- library: jackson-core
//! //- library: jackson-databind
//! //- /com/demo/Main.kt
//! ```

const FILE_HEADER: &str = "//- /";
const JDK_HEADER: &str = "//- jdk:";
const SOURCE_LEVEL_HEADER: &str = "//- source-level:";
const LIBRARY_HEADER: &str = "//- library:";
/// The Java level of the project a case without a `//- source-level:` line
/// is read in.
pub(super) const DEFAULT_SOURCE_LEVEL: &str = "21";

/// The smallest Maven project the servers import as a Java project of
/// `level`: the one every case is read in, and the one a
/// `//- source-level:` case asks for.
pub(super) fn java_pom(level: &str) -> String {
    format!(
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>javak.lsp</groupId>
  <artifactId>compat</artifactId>
  <version>1</version>
  <properties>
    <maven.compiler.source>{level}</maven.compiler.source>
    <maven.compiler.target>{level}</maven.compiler.target>
    <project.build.sourceEncoding>UTF-8</project.build.sourceEncoding>
  </properties>
</project>
"#
    )
}
/// The JDK a case without a `//- jdk:` line is read against.
pub(super) const DEFAULT_JDK: &str = "25";
const NOT_OPEN: &str = "(not open)";
const CURSOR: &str = "$0";
const SELECTION_END: &str = "$1";

pub(super) struct Fixture {
    pub(super) files: Vec<FixtureFile>,
    pub(super) cursor: Cursor,
    /// Where a selection from [`Self::cursor`] ends: `$1`, in the same file.
    pub(super) selection_end: Option<Cursor>,
    /// The JDK's major version (`25`): a directory of `src/integrationtest/jdk`.
    pub(super) jdk: String,
    /// The Java level the project's `pom.xml` declares (`8`), when the
    /// case does not take [`DEFAULT_SOURCE_LEVEL`].
    pub(super) source_level: Option<String>,
    /// The pinned libraries (`versions.toml`) the case puts on the
    /// classpath, in the order the case names them.
    pub(super) libraries: Vec<String>,
}

pub(super) struct FixtureFile {
    /// Path below the workspace root, `/`-separated.
    pub(super) path: String,
    pub(super) text: String,
    /// Marked `(not open)`: on disk, and never opened in the editor.
    not_open: bool,
}

impl FixtureFile {
    /// Whether the editor opens the file: a source file not marked
    /// `(not open)`. A build file (`pom.xml`) is never opened.
    pub(super) fn is_opened(&self) -> bool {
        !self.not_open && crate::language::Language::of_path(&self.path).is_some()
    }
}

/// A zero-based LSP position in one of the fixture's files.
pub(super) struct Cursor {
    pub(super) path: String,
    pub(super) line: u32,
    pub(super) character: u32,
}

impl Fixture {
    pub(super) fn parse(source: &str) -> Self {
        let mut files: Vec<FixtureFile> = Vec::new();
        let mut jdk = DEFAULT_JDK.to_owned();
        let mut source_level = None;
        let mut libraries: Vec<String> = Vec::new();
        for line in source.trim_start().lines() {
            if let Some(version) = line.strip_prefix(JDK_HEADER).filter(|_| files.is_empty()) {
                jdk = version.trim().to_owned();
                continue;
            }
            if let Some(level) = line
                .strip_prefix(SOURCE_LEVEL_HEADER)
                .filter(|_| files.is_empty())
            {
                source_level = Some(level.trim().to_owned());
                continue;
            }
            if let Some(name) = line
                .strip_prefix(LIBRARY_HEADER)
                .filter(|_| files.is_empty())
            {
                let name = name.trim().to_owned();
                assert!(!name.is_empty(), "`//- library:` names a library");
                if !libraries.contains(&name) {
                    libraries.push(name);
                }
                continue;
            }
            if let Some(header) = line.strip_prefix(FILE_HEADER) {
                let header = header.trim();
                let path = header.strip_suffix(NOT_OPEN);
                files.push(FixtureFile {
                    path: path.unwrap_or(header).trim().to_owned(),
                    text: String::new(),
                    not_open: path.is_some(),
                });
                continue;
            }
            let file = files
                .last_mut()
                .expect("a fixture starts with a `//- /path` line");
            file.text.push_str(line);
            file.text.push('\n');
        }
        let cursor = take_cursor(&mut files);
        let selection_end = take_selection_end(&mut files, &cursor);
        Self {
            files,
            cursor,
            selection_end,
            jdk,
            source_level,
            libraries,
        }
    }
}

fn take_cursor(files: &mut [FixtureFile]) -> Cursor {
    let mut cursors = Vec::new();
    for file in files.iter_mut() {
        while let Some(offset) = file.text.find(CURSOR) {
            file.text.replace_range(offset..offset + CURSOR.len(), "");
            cursors.push(cursor_at(&file.path, &file.text, offset));
        }
    }
    assert_eq!(cursors.len(), 1, "a fixture has exactly one `$0`");
    cursors.remove(0)
}

fn take_selection_end(files: &mut [FixtureFile], cursor: &Cursor) -> Option<Cursor> {
    let file = files.iter_mut().find(|file| file.path == cursor.path)?;
    let offset = file.text.find(SELECTION_END)?;
    file.text
        .replace_range(offset..offset + SELECTION_END.len(), "");
    Some(cursor_at(&file.path, &file.text, offset))
}

fn cursor_at(path: &str, text: &str, offset: usize) -> Cursor {
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
    Cursor {
        path: path.to_owned(),
        line: before.matches('\n').count() as u32,
        character: before[line_start..].encode_utf16().count() as u32,
    }
}

impl Fixture {
    /// One file, `line` of it is `text` and the cursor `character` into it:
    /// what is known of a real project's file once it is gone. The lines
    /// before it are empty.
    pub(super) fn one_line_of(path: &str, line: u32, text: &str, character: u32) -> Self {
        Self {
            files: vec![FixtureFile {
                path: path.to_owned(),
                text: "\n".repeat(line as usize) + text,
                not_open: false,
            }],
            cursor: Cursor {
                path: path.to_owned(),
                line,
                character,
            },
            selection_end: None,
            jdk: DEFAULT_JDK.to_owned(),
            source_level: None,
            libraries: Vec::new(),
        }
    }

    /// Writes every file below `directory`, as a project on disk.
    pub(super) fn write_to(&self, directory: &std::path::Path) {
        for file in &self.files {
            let path = directory.join(&file.path);
            let parent = path.parent().expect("a fixture path has a directory");
            std::fs::create_dir_all(parent).expect("the fixture directory is writable");
            std::fs::write(&path, &file.text).expect("the fixture file is writable");
        }
    }

    /// Line `index` (zero-based) of the file at `/path`.
    pub(super) fn line(&self, path: &str, index: usize) -> Option<&str> {
        let file = self
            .files
            .iter()
            .find(|file| path.strip_prefix('/') == Some(file.path.as_str()))?;
        file.text.lines().nth(index)
    }

    /// The text of the file at `path` (no leading `/`).
    pub(super) fn text(&self, path: &str) -> Option<&str> {
        let file = self.files.iter().find(|file| file.path == path)?;
        Some(&file.text)
    }

    /// How many lines the file at `path` (no leading `/`) has.
    pub(super) fn line_count(&self, path: &str) -> usize {
        self.text(path).map_or(0, |text| text.lines().count())
    }

    /// The identifier the cursor is in or right after.
    pub(super) fn word_at_cursor(&self) -> String {
        let line = self
            .line(&format!("/{}", self.cursor.path), self.cursor.line as usize)
            .unwrap_or_default();
        let units: Vec<u16> = line.encode_utf16().collect();
        let split = (self.cursor.character as usize).min(units.len());
        let before = String::from_utf16_lossy(&units[..split]);
        let after = String::from_utf16_lossy(&units[split..]);
        let head: String = before
            .chars()
            .rev()
            .take_while(|character| is_identifier_part(*character))
            .collect();
        let tail: String = after
            .chars()
            .take_while(|character| is_identifier_part(*character))
            .collect();
        head.chars().rev().chain(tail.chars()).collect()
    }
}

fn is_identifier_part(character: char) -> bool {
    character.is_alphanumeric() || character == '_'
}

#[test]
fn a_jdk_line_picks_the_jdk_before_the_first_file() {
    let fixture = Fixture::parse("//- jdk: 17\n//- /A.java\nclass A$0 {}\n");
    assert_eq!(fixture.jdk, "17");
    assert_eq!(fixture.files.len(), 1);
    assert_eq!(fixture.files[0].text, "class A {}\n");

    let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n//- jdk: 17\n");
    assert_eq!(
        fixture.jdk, DEFAULT_JDK,
        "inside a file it is the file's text"
    );
    assert!(fixture.files[0].text.contains("//- jdk: 17"));
}

#[test]
fn a_source_level_line_sets_the_projects_level_before_the_first_file() {
    let fixture = Fixture::parse("//- jdk: 17\n//- source-level: 8\n//- /A.java\nclass A$0 {}\n");
    assert_eq!(fixture.jdk, "17");
    assert_eq!(fixture.source_level.as_deref(), Some("8"));
    assert_eq!(fixture.files[0].text, "class A {}\n");

    let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n");
    assert_eq!(fixture.source_level, None, "no line, the default project");

    let fixture = Fixture::parse("//- /A.java\nclass A$0 {}\n//- source-level: 8\n");
    assert_eq!(
        fixture.source_level, None,
        "inside a file it is the file's text"
    );
}

#[test]
fn the_pom_of_a_level_names_it_as_source_and_target() {
    let pom = java_pom("8");
    assert!(pom.contains("<maven.compiler.source>8</maven.compiler.source>"));
    assert!(pom.contains("<maven.compiler.target>8</maven.compiler.target>"));
    assert!(java_pom(DEFAULT_SOURCE_LEVEL).contains("<maven.compiler.source>21<"));
}

#[test]
fn library_lines_name_the_libraries_before_the_first_file() {
    let fixture = Fixture::parse(
        "//- jdk: 17\n//- library: jackson-core\n//- library: jackson-databind\n//- library: jackson-core\n//- /A.kt\nclass A$0\n",
    );
    assert_eq!(fixture.jdk, "17");
    assert_eq!(fixture.libraries, ["jackson-core", "jackson-databind"]);
    assert_eq!(fixture.files[0].text, "class A\n");

    let fixture = Fixture::parse("//- /A.kt\nclass A$0\n//- library: jackson-core\n");
    assert!(
        fixture.libraries.is_empty(),
        "inside a file it is the file's text"
    );
    assert!(fixture.files[0].text.contains("//- library: jackson-core"));
}
