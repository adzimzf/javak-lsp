//! The versions the recordings and the benchmark are made against, read
//! from `versions.toml`, and the checks that keep a run on them.
//!
//! One rule: a server or a JDK that is not the pinned one gives answers
//! that are no reference. Such a run stops, unless `ALLOW_UNPINNED=1`.

use std::path::Path;

use sha2::{Digest, Sha256};

const FILE: &str = include_str!("versions.toml");

/// What `versions.toml` says of one download.
pub(super) struct Pin {
    pub(super) version: String,
    pub(super) url: String,
    pub(super) sha256: String,
}

/// The value of `key` in `[section]` of `text`: the lines `key = "value"`.
fn value_in(text: &str, section: &str, key: &str) -> Option<String> {
    let mut inside = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == format!("[{section}]");
        } else if inside
            && let Some((name, value)) = line.split_once('=')
            && name.trim() == key
        {
            return Some(value.trim().trim_matches('"').to_owned());
        }
    }
    None
}

/// The pin of `section` (`jdtls`, `lombok`, `kotlin-lsp`).
pub(super) fn pin(section: &str) -> Pin {
    let read = |key| {
        value_in(FILE, section, key)
            .unwrap_or_else(|| panic!("versions.toml: [{section}] has no `{key}`"))
    };
    Pin {
        version: read("version"),
        url: read("url"),
        sha256: read("sha256"),
    }
}

/// A third-party library of `versions.toml` (`[library.<name>]`): a jar and,
/// when Maven Central has one, its sources jar. The jar's file name is the
/// last part of its URL.
pub(super) struct LibraryPin {
    pub(super) name: String,
    pub(super) group: String,
    pub(super) jar: Pin,
    /// The sources jar's URL and SHA-256 (`sources_url`, `sources_sha256`).
    pub(super) sources: Option<Pin>,
}

/// The names of the libraries `versions.toml` pins, in file order.
pub(super) fn library_names() -> Vec<String> {
    names_in(FILE)
}

fn names_in(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter_map(|line| line.strip_prefix("[library.")?.strip_suffix(']'))
        .map(str::to_owned)
        .collect()
}

/// The library `name`, or a panic that lists the pinned names: a case that
/// asks for a library `versions.toml` does not pin is a mistake in the case.
pub(super) fn library(name: &str) -> LibraryPin {
    let section = format!("library.{name}");
    assert!(
        names_in(FILE).iter().any(|known| known == name),
        "`//- library: {name}`: versions.toml pins no such library (it pins {})",
        library_names().join(", ")
    );
    let read = |key: &str| value_in(FILE, &section, key);
    let need = |key: &str| {
        read(key).unwrap_or_else(|| panic!("versions.toml: [{section}] has no `{key}`"))
    };
    let version = need("version");
    let sources = read("sources_url").map(|url| Pin {
        version: version.clone(),
        url,
        sha256: need("sources_sha256"),
    });
    LibraryPin {
        name: name.to_owned(),
        group: need("group"),
        jar: Pin {
            version,
            url: need("url"),
            sha256: need("sha256"),
        },
        sources,
    }
}

/// The SHA-256 of a file, in lower-case hex.
pub(super) fn sha256_of(file: &Path) -> String {
    let bytes = std::fs::read(file).unwrap_or_else(|error| panic!("{}: {error}", file.display()));
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Stops when `file` is not the download `pin` names.
pub(super) fn check_download(file: &Path, pin: &Pin, what: &str) {
    let actual = sha256_of(file);
    assert!(
        actual == pin.sha256,
        "{what} {}: the download has SHA-256 {actual}, versions.toml pins {}",
        pin.version,
        pin.sha256
    );
}

/// True when the run may use a server or a JDK that is not the pinned one.
pub(super) fn unpinned_allowed() -> bool {
    std::env::var("ALLOW_UNPINNED").is_ok_and(|value| value == "1")
}

/// The command an environment variable asks for, as a pinned run takes it.
/// `pinned` (or nothing) is the pinned download. Any other command needs
/// `ALLOW_UNPINNED=1`, and says it is not a reference.
pub(super) fn command_or_pinned(variable: &str, command: &str) -> Option<String> {
    if matches!(command, "" | "1" | "pinned") {
        return None;
    }
    assert!(
        unpinned_allowed(),
        "{variable}={command:?} is not the pinned server of versions.toml. Leave it unset (or \
         `pinned`) to use the pinned download, or set ALLOW_UNPINNED=1 to use this one: its \
         answers are then not a reference."
    );
    eprintln!("warning: {variable} is not the pinned server; its answers are not a reference");
    Some(command.to_owned())
}

/// Why `home` is not a JDK to record against, if it is not: for every
/// entry of the harness JDK `major`'s `src.zip`, the JDK must hold the
/// same bytes. The harness reads those entries, jdtls reads `home`'s.
pub(super) fn jdk_problem(home: &Path, harness: &Path) -> Option<String> {
    let open = |path: &Path| {
        std::fs::File::open(path)
            .ok()
            .and_then(|file| zip::ZipArchive::new(file).ok())
    };
    let mut ours = open(&harness.join("lib/src.zip"))?;
    let mut theirs = match open(&home.join("lib/src.zip")) {
        Some(archive) => archive,
        None => return Some(format!("{} has no readable lib/src.zip", home.display())),
    };
    let mut different = Vec::new();
    for index in 0..ours.len() {
        let Ok(entry) = ours.by_index(index) else {
            continue;
        };
        let (name, crc) = (entry.name().to_owned(), entry.crc32());
        drop(entry);
        match theirs.by_name(&name) {
            Ok(other) if other.crc32() == crc => {}
            _ => different.push(name),
        }
    }
    if different.is_empty() {
        return None;
    }
    Some(format!(
        "{} is not the JDK the harness JDK was cut from: {} of its source files differ, for \
         example {}. Record with that build, or set ALLOW_UNPINNED=1.",
        home.display(),
        different.len(),
        different[..different.len().min(3)].join(", ")
    ))
}

#[test]
fn versions_file_is_complete() {
    for section in ["jdtls", "lombok", "kotlin-lsp"] {
        let pin = pin(section);
        assert_eq!(
            pin.sha256.len(),
            64,
            "{section}: a SHA-256 is 64 hex digits"
        );
        assert!(
            pin.url.contains(&pin.version),
            "{section}: the URL names the version"
        );
    }
}

#[test]
fn value_is_read_from_its_section() {
    let text = "[a]\nx = \"1\"\n[b]\nx = \"2\"\n";
    assert_eq!(value_in(text, "b", "x").as_deref(), Some("2"));
    assert_eq!(value_in(text, "c", "x"), None);
}

#[test]
fn every_library_is_pinned_by_url_and_sha256() {
    let names = library_names();
    assert!(!names.is_empty(), "versions.toml pins a library");
    for name in names {
        let pin = library(&name);
        let jar = format!("{name}-{}.jar", pin.jar.version);
        assert!(
            pin.jar.url.starts_with("https://repo1.maven.org/maven2/")
                && pin.jar.url.ends_with(&jar),
            "{name}: the jar is `{jar}` on Maven Central"
        );
        assert_eq!(
            pin.jar.sha256.len(),
            64,
            "{name}: a SHA-256 is 64 hex digits"
        );
        if let Some(sources) = pin.sources {
            assert!(
                sources
                    .url
                    .ends_with(&format!("{name}-{}-sources.jar", pin.jar.version)),
                "{name}: the sources jar is `<jar name>-sources.jar`"
            );
            assert_eq!(
                sources.sha256.len(),
                64,
                "{name}: a SHA-256 is 64 hex digits"
            );
        }
    }
}

#[test]
fn library_names_are_read_from_their_sections() {
    let text = "[jdtls]\nversion = \"1\"\n[library.a-b]\nx = \"1\"\n[library.c]\n";
    assert_eq!(names_in(text), vec!["a-b".to_owned(), "c".to_owned()]);
}

#[test]
#[should_panic(expected = "versions.toml pins no such library")]
fn a_library_that_is_not_pinned_is_refused() {
    library("no-such-library");
}
