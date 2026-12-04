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

const FILE_HEADER: &str = "//- /";
const JDK_HEADER: &str = "//- jdk:";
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
        for line in source.trim_start().lines() {
            if let Some(version) = line.strip_prefix(JDK_HEADER).filter(|_| files.is_empty()) {
                jdk = version.trim().to_owned();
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
