//! Third-party libraries a case puts on the project's classpath with a
//! `//- library: <name>` line ([`super::fixture`]).
//!
//! The libraries are pinned in `versions.toml` (`[library.<name>]`: the
//! Maven Central URL and the SHA-256 of the jar and of its sources jar).
//!
//! - The Kotlin LSP is recorded against the pinned bytes: the harness
//!   downloads each jar once into `~/.cache/javak-lsp/libraries`, checks
//!   its SHA-256, and lays the files out as a local Maven repository
//!   ([`maven_repository`]) the project's `pom.xml` names ([`pom_parts`]).
//!   Nothing is fetched from the network by the Kotlin LSP itself.
//! - This crate's server replays without the network: it reads the sources
//!   the case needs from `libraries/<name>/<jar name>-sources.jar`, cut from
//!   the pinned sources jar and committed ([`rebuild_library_sources`]),
//! - A class the sources jar does not hold is read from the class file, as
//!   the Kotlin LSP reads it. The class files a case needs are listed in
//!   `libraries/<name>/classes.txt`, cut from the pinned jar into
//!   `libraries/<name>/<jar name>.jar` and committed by the same test,
//!   as the harness's JDK and Kotlin stdlib sources are. The jar is named
//!   as the library's own sources jar, so a place in it is named
//!   `<library>/<jar name>/…` ([`super::places`]).

use std::path::{Path, PathBuf};
use std::process::Command;

use super::pins::{self, LibraryPin, Pin};

/// Where the harness keeps what it cuts from the libraries' sources jars:
/// `libraries/<name>/files.txt` lists the entries, and the cut jar
/// `libraries/<name>/<name>-<version>-sources.jar` holds them.
/// [`CLASSES`] does the same for the class files of the jar.
const COMMITTED: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/integrationtest/libraries");

/// One committed cut of a pinned jar: the list of its entries, and what the
/// cut jar's name ends in after `<name>-<version>`.
struct Cut {
    list: &'static str,
    suffix: &'static str,
}

const SOURCES: Cut = Cut {
    list: "files.txt",
    suffix: "-sources.jar",
};
const CLASSES: Cut = Cut {
    list: "classes.txt",
    suffix: ".jar",
};

/// A library's pinned download, in the cache.
pub(super) struct Downloaded {
    pub(super) jar: PathBuf,
    pub(super) sources: Option<PathBuf>,
}

/// The pinned jar (and sources jar) of `name`, downloaded into
/// `~/.cache/javak-lsp/libraries/<name>/<version>` when the cache does not
/// hold exactly those bytes. A download that is not the pinned one stops
/// the run ([`pins::check_download`]).
pub(super) fn download(name: &str) -> Downloaded {
    let library = pins::library(name);
    let home = std::env::var("HOME").expect("HOME is set");
    let directory = Path::new(&home)
        .join(".cache/javak-lsp/libraries")
        .join(name)
        .join(&library.jar.version);
    std::fs::create_dir_all(&directory).expect("the cache is writable");
    let fetch = |pin: &Pin, suffix: &str| {
        let file = directory.join(format!("{name}-{}{suffix}", pin.version));
        if file.is_file() && pins::sha256_of(&file) == pin.sha256 {
            return file;
        }
        let partial = file.with_extension("jar.part");
        eprintln!("downloading {}", pin.url);
        let status = Command::new("curl")
            .args(["-fsSL", "-o"])
            .arg(&partial)
            .arg(&pin.url)
            .status()
            .unwrap_or_else(|error| panic!("curl runs: {error}"));
        assert!(status.success(), "{name}: {} downloads", pin.url);
        pins::check_download(&partial, pin, name);
        std::fs::rename(&partial, &file).expect("the cache is writable");
        file
    };
    Downloaded {
        jar: fetch(&library.jar, ".jar"),
        sources: library
            .sources
            .as_ref()
            .map(|pin| fetch(pin, "-sources.jar")),
    }
}

/// A local Maven repository holding `names`' pinned jars (and sources
/// jars), each with a `pom` that has no dependencies of its own: the
/// project names every jar it needs. Kept alive by the returned directory.
pub(super) fn maven_repository(names: &[String]) -> tempfile::TempDir {
    let repository = tempfile::tempdir().expect("a temporary directory");
    for name in names {
        let library = pins::library(name);
        let downloaded = download(name);
        let directory = repository
            .path()
            .join(library.group.replace('.', "/"))
            .join(name)
            .join(&library.jar.version);
        std::fs::create_dir_all(&directory).expect("the repository is writable");
        let stem = format!("{name}-{}", library.jar.version);
        std::fs::copy(&downloaded.jar, directory.join(format!("{stem}.jar")))
            .expect("the jar is copied");
        if let Some(sources) = &downloaded.sources {
            std::fs::copy(sources, directory.join(format!("{stem}-sources.jar")))
                .expect("the sources jar is copied");
        }
        std::fs::write(directory.join(format!("{stem}.pom")), library_pom(&library))
            .expect("the pom is writable");
    }
    repository
}

fn library_pom(library: &LibraryPin) -> String {
    format!(
        r#"<project xmlns="http://maven.apache.org/POM/4.0.0">
  <modelVersion>4.0.0</modelVersion>
  <groupId>{}</groupId>
  <artifactId>{}</artifactId>
  <version>{}</version>
</project>
"#,
        library.group, library.name, library.jar.version
    )
}

/// The `<repositories>` and `<dependency>` text a project's `pom.xml` adds
/// for `names`, the repository being `repository`'s directory. Empty when
/// there is no library.
pub(super) fn pom_parts(names: &[String], repository: Option<&Path>) -> (String, String) {
    let Some(repository) = repository.filter(|_| !names.is_empty()) else {
        return (String::new(), String::new());
    };
    let dependencies: String = names
        .iter()
        .map(|name| {
            let library = pins::library(name);
            format!(
                "    <dependency>\n      <groupId>{}</groupId>\n      <artifactId>{name}</artifactId>\n      <version>{}</version>\n    </dependency>\n",
                library.group, library.jar.version
            )
        })
        .collect();
    let repositories = format!(
        "  <repositories>\n    <repository>\n      <id>pinned-libraries</id>\n      <url>file://{}</url>\n    </repository>\n  </repositories>\n",
        repository.display()
    );
    (repositories, dependencies)
}

/// The committed `cut` jar of `name`, if the library has one.
fn committed(name: &str, cut: &Cut) -> Option<PathBuf> {
    let library = pins::library(name);
    let jar = Path::new(COMMITTED)
        .join(name)
        .join(format!("{name}-{}{}", library.jar.version, cut.suffix));
    jar.is_file().then_some(jar)
}

/// The jars this crate's server reads for a case that names `names`, as
/// the server's binary libraries: a library with a cut class jar gives one
/// pair (class jar, its cut sources jar or none), and a library with only a
/// cut sources jar goes into `sources`.
pub(super) fn add_committed_jars(
    names: &[String],
    sources: &mut Vec<PathBuf>,
) -> Vec<(PathBuf, Option<PathBuf>)> {
    let mut pairs = Vec::new();
    for name in names {
        match (committed(name, &CLASSES), committed(name, &SOURCES)) {
            (Some(class), source) => pairs.push((class, source)),
            (None, Some(source)) => sources.push(source),
            (None, None) => {}
        }
    }
    pairs
}

/// The entries `libraries/<name>/<list>` names (one per line, `#` starts a
/// comment), or none when the library has no such file.
fn wanted_entries(name: &str, cut: &Cut) -> Vec<String> {
    let list = std::fs::read_to_string(Path::new(COMMITTED).join(name).join(cut.list))
        .unwrap_or_default();
    let mut wanted: Vec<String> = list
        .lines()
        .map(|line| line.split('#').next().unwrap_or_default().trim().to_owned())
        .filter(|line| !line.is_empty())
        .collect();
    wanted.sort();
    wanted.dedup();
    wanted
}

/// Cuts `entries` of the sources jar `source` into `target`.
fn cut(source: &Path, entries: &[String], target: &Path) {
    let mut archive = zip::ZipArchive::new(
        std::fs::File::open(source)
            .unwrap_or_else(|error| panic!("{} opens: {error}", source.display())),
    )
    .expect("the sources jar is a zip");
    std::fs::create_dir_all(target.parent().expect("a directory")).expect("writable");
    let mut writer =
        zip::ZipWriter::new(std::fs::File::create(target).expect("the zip is writable"));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(9));
    for entry in entries {
        let mut file = archive
            .by_name(entry)
            .unwrap_or_else(|error| panic!("{} has no {entry}: {error}", source.display()));
        let mut text = Vec::new();
        std::io::Read::read_to_end(&mut file, &mut text).expect("an entry is readable");
        writer
            .start_file(entry.as_str(), options)
            .expect("an entry starts");
        std::io::Write::write_all(&mut writer, &text).expect("an entry is written");
    }
    writer.finish().expect("the zip is finished");
}

/// Rebuilds every committed jar from the pinned download: for each
/// `libraries/<name>/files.txt` the entries of the sources jar it lists, and
/// for each `classes.txt` those of the jar, both pinned in `versions.toml`.
/// Run it after adding an entry or a library:
///
/// ```text
/// cargo test --lib integrationtest::library::rebuild_library_sources -- --ignored
/// ```
#[test]
#[ignore = "downloads the pinned libraries; run it by hand"]
fn rebuild_library_sources() {
    for name in pins::library_names() {
        for part in [&SOURCES, &CLASSES] {
            let wanted = wanted_entries(&name, part);
            if wanted.is_empty() {
                continue;
            }
            let downloaded = download(&name);
            let source = if part.list == SOURCES.list {
                downloaded.sources.unwrap_or_else(|| {
                    panic!(
                        "{name}: {} lists entries, but no sources jar is pinned",
                        part.list
                    )
                })
            } else {
                downloaded.jar
            };
            let version = pins::library(&name).jar.version;
            let target = Path::new(COMMITTED)
                .join(&name)
                .join(format!("{name}-{version}{}", part.suffix));
            cut(&source, &wanted, &target);
            eprintln!("{name}: {} files from {}", wanted.len(), source.display());
        }
    }
}

#[test]
fn a_committed_jar_holds_what_its_list_names() {
    // Replay never downloads: each committed jar's entries are compared with
    // its list, so a list and a jar that drift apart are found without the
    // network.
    for name in pins::library_names() {
        for part in [&SOURCES, &CLASSES] {
            let wanted = wanted_entries(&name, part);
            let jar = committed(&name, part);
            assert_eq!(
                wanted.is_empty(),
                jar.is_none(),
                "{name}: libraries/{name}/{} and its committed jar go together",
                part.list
            );
            let Some(jar) = jar else { continue };
            let archive = zip::ZipArchive::new(std::fs::File::open(&jar).expect("the jar opens"))
                .expect("the jar is a zip");
            let mut held: Vec<String> = archive.file_names().map(str::to_owned).collect();
            held.sort();
            assert_eq!(held, wanted, "{name}: {}", jar.display());
        }
    }
}

#[test]
fn pom_parts_name_each_library_and_the_repository() {
    let names = vec!["jackson-core".to_owned(), "jackson-databind".to_owned()];
    let (repositories, dependencies) = pom_parts(&names, Some(Path::new("/tmp/repo")));
    assert!(repositories.contains("<url>file:///tmp/repo</url>"));
    assert!(dependencies.contains("<artifactId>jackson-core</artifactId>"));
    assert!(dependencies.contains("<groupId>com.fasterxml.jackson.core</groupId>"));
    assert!(dependencies.contains("<version>2.17.1</version>"));
    assert_eq!(
        pom_parts(&[], Some(Path::new("/tmp/repo"))),
        (String::new(), String::new())
    );
}

#[test]
fn a_download_that_is_not_the_pin_is_refused() {
    let directory = tempfile::tempdir().expect("a temporary directory");
    let file = directory.path().join("x.jar");
    std::fs::write(&file, b"not the jar").expect("writable");
    let pin = pins::library("jackson-core").jar;
    let result = std::panic::catch_unwind(|| pins::check_download(&file, &pin, "jackson-core"));
    assert!(result.is_err(), "another SHA-256 stops the run");
}
