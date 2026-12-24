//! The project the servers read: `fixture_project/`, written to a disk.
//!
//! Two of its files are made from parts that repeat, so that they are as
//! large as the files that are slow in real projects: `Book.java` has
//! about 2,000 lines (an enum whose constants hold a `switch` with loops,
//! lambdas and many calls of overloaded methods, then many documented
//! members), and `Journal.java` has the overloads they call. Nothing in it
//! is random, so every run and both servers read the same text.

use std::path::{Path, PathBuf};

/// The constants of `Book`: how many places there are of each kind.
pub(super) const STATES: usize = 10;
/// The groups of documented members after them.
const MEMBER_GROUPS: usize = 20;

pub(super) const BOOK: &str = "src/main/java/com/demo/ledger/Book.java";
pub(super) const REPORT: &str = "src/main/kotlin/com/demo/ledger/Report.kt";
pub(super) const JOURNAL: &str = "src/main/java/com/demo/ledger/Journal.java";

macro_rules! part {
    ($name:literal) => {
        include_str!(concat!("fixture_project/", $name))
    };
}

/// The files that are used as they are.
const PLAIN: &[(&str, &str)] = &[
    (
        "src/main/java/com/demo/ledger/Account.java",
        part!("Account.java"),
    ),
    (
        "src/main/java/com/demo/ledger/Entry.java",
        part!("Entry.java"),
    ),
    (
        "src/main/java/com/demo/ledger/Kind.java",
        part!("Kind.java"),
    ),
    (
        "src/main/java/com/demo/ledger/Money.java",
        part!("Money.java"),
    ),
    (
        "src/main/java/com/demo/ledger/Posting.java",
        part!("Posting.java"),
    ),
];

/// A position in a text, counted from 0, as LSP does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Place {
    pub(super) line: usize,
    pub(super) character: usize,
}

/// The place just after the first `before` in `text`, which must hold it.
pub(super) fn after(text: &str, before: &str) -> Place {
    within(text, before, before.len())
}

/// The place `characters` after the start of the first `code` in `text`,
/// which must hold it.
pub(super) fn within(text: &str, code: &str, characters: usize) -> Place {
    let offset = text
        .find(code)
        .unwrap_or_else(|| panic!("the fixture has no `{code}`"))
        + characters;
    let line_start = text[..offset].rfind('\n').map_or(0, |at| at + 1);
    Place {
        line: text[..offset].matches('\n').count(),
        // The fixture is ASCII, so a byte is a UTF-16 unit.
        character: offset - line_start,
    }
}

/// The texts of the files a scenario asks about.
pub(super) struct Project {
    pub(super) book: String,
    pub(super) journal: String,
    pub(super) report: String,
}

impl Project {
    pub(super) fn new() -> Self {
        let closed = |body: String, tail: &str| format!("{body}{tail}");
        let states = repeated(part!("Book.java.state"), STATES);
        let tail = part!("Book.java.tail")
            .strip_suffix("}\n")
            .expect("the tail ends the enum");
        Self {
            book: closed(
                format!("{}{states}{tail}", part!("Book.java.head")),
                &(repeated(part!("Book.java.group"), MEMBER_GROUPS) + "}\n"),
            ),
            journal: closed(
                part!("Journal.java.head").to_owned(),
                &(repeated(part!("Journal.java.group"), STATES) + "}\n"),
            ),
            report: part!("Report.kt").to_owned(),
        }
    }

    /// Writes the project below `directory`.
    pub(super) fn write(&self, directory: &Path) {
        let made = [
            (BOOK, self.book.as_str()),
            (JOURNAL, self.journal.as_str()),
            (REPORT, self.report.as_str()),
        ];
        for (path, text) in PLAIN.iter().copied().chain(made) {
            let path: PathBuf = directory.join(path);
            let parent = path.parent().expect("a file has a directory");
            std::fs::create_dir_all(parent).expect("the project directory is writable");
            std::fs::write(&path, text).expect("the project file is writable");
        }
    }
}

/// `part` once for each number from 1 to `count`: `@N@` is the number with
/// two digits, `@I@` as it is, `@NEXT@` the one that follows (the first
/// after the last) and `@END@` what ends an enum constant.
fn repeated(part: &str, count: usize) -> String {
    (1..=count)
        .map(|number| {
            part.replace("@NEXT@", &format!("{:02}", number % count + 1))
                .replace("@N@", &format!("{number:02}"))
                .replace("@I@", &number.to_string())
                .replace("@END@", if number == count { ";" } else { "," })
        })
        .collect()
}

#[test]
fn the_large_file_has_about_two_thousand_lines_and_no_part_left() {
    let project = Project::new();
    let lines = project.book.lines().count();
    assert!((1_900..2_100).contains(&lines), "{lines} lines");
    for text in [&project.book, &project.journal] {
        assert!(
            !text.contains('@') || !text.contains("@N@"),
            "a part is left"
        );
        assert_eq!(text.matches('{').count(), text.matches('}').count());
    }
    assert!(project.book.is_ascii() && project.report.is_ascii());
}

#[test]
fn the_project_is_the_same_each_time() {
    assert_eq!(Project::new().book, Project::new().book);
}

#[test]
fn a_place_is_counted_from_zero() {
    let place = after("ab\ncd.ef", "cd.");
    assert_eq!(
        place,
        Place {
            line: 1,
            character: 3
        }
    );
}
