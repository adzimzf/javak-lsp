//! The JDK each benchmarked project runs on.
//!
//! A build tool refuses a JDK it does not know ("Gradle 8.8 does not
//! support Java 25, which runs it"), and a run that fails for that reason
//! says nothing about javak-lsp. So the ambient `JAVA_HOME` is not trusted:
//! for each project the newest installed JDK its build tool supports is
//! chosen, and the same one is given (as `JAVA_HOME`, first on the `PATH`)
//! to the build tool and to both servers, so the comparison stays fair.
//!
//! What decides:
//!
//! - **the ceiling**: Gradle's compatibility matrix for the version the
//!   project's wrapper pins ([`gradle_max_java`]); Maven has none;
//! - **the floor**: the newest of what the build tool needs to run
//!   ([`gradle_min_java`]), what the servers need to run ([`SERVER_FLOOR`]),
//!   and the level the project's own build files ask for
//!   (`sourceCompatibility`, `jvmToolchain`, `maven.compiler.release`…);
//! - **an override**, which wins over both: `JDTLS_COMPAT_JDK_<PROJECT>`
//!   (the name upper-cased, `-` as `_`), `JDTLS_COMPAT_JDK` for every
//!   project, or [`super::catalog::Repo::jdk`]. A major (`21`) names the
//!   newest installed JDK of it, a path names that JDK.
//!
//! Installed JDKs are found, in this order, from `JAVA_HOME`, sdkman
//! (`$SDKMAN_CANDIDATES_DIR` or `~/.sdkman/candidates`), macOS's
//! `/usr/libexec/java_home -V` and `JavaVirtualMachines` folders,
//! `/usr/lib/jvm` and `~/.jdks`. A JDK without its full `lib/src.zip` is
//! never chosen: jdtls would answer from class files javak-lsp cannot see.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::catalog::{Build, Repo};

/// The oldest JDK the reference servers run on: jdtls (the launcher runs on
/// `JAVA_HOME`) needs Java 21. Not verified against a Java 17 run.
pub(super) const SERVER_FLOOR: u32 = 21;

/// An installed JDK.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Jdk {
    pub(super) home: PathBuf,
    pub(super) major: u32,
    /// `JAVA_RUNTIME_VERSION` of its `release` file, else `JAVA_VERSION`.
    pub(super) version: String,
    /// Where it was found: `JAVA_HOME`, `sdkman`, `java_home`, `/usr/lib/jvm`…
    pub(super) origin: &'static str,
}

impl Jdk {
    /// How a recording and the report name it.
    pub(super) fn describe(&self) -> String {
        format!("{} ({})", self.version, self.home.display())
    }
}

/// What a project's JDK must satisfy, and why.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Requirement {
    pub(super) project: String,
    pub(super) min: u32,
    pub(super) max: Option<u32>,
    /// Each fact behind `min` and `max`, for the log and the error.
    pub(super) reasons: Vec<String>,
}

impl Requirement {
    fn range(&self) -> String {
        match self.max {
            Some(max) => format!("Java {}..{max}", self.min),
            None => format!("Java {}+", self.min),
        }
    }
}

/// What the harness gives a project's build tool and servers.
#[derive(Debug)]
pub(super) struct Selection {
    pub(super) jdk: Jdk,
    pub(super) why: String,
}

impl Selection {
    /// `JAVA_HOME`, and the `PATH` with the JDK's `bin` first.
    pub(super) fn environment(&self, path: Option<OsString>) -> Vec<(String, String)> {
        let mut directories = vec![self.jdk.home.join("bin")];
        directories.extend(std::env::split_paths(&path.unwrap_or_default()));
        let path = std::env::join_paths(directories)
            .map(|joined| joined.to_string_lossy().into_owned())
            .unwrap_or_default();
        vec![
            (
                "JAVA_HOME".to_owned(),
                self.jdk.home.to_string_lossy().into_owned(),
            ),
            ("PATH".to_owned(), path),
        ]
    }
}

// ------------------------------------------------------------- requirement

/// The newest Java a Gradle version runs on, from Gradle's compatibility
/// matrix (older than 4.3 is Java 8).
pub(super) fn gradle_max_java(version: (u32, u32)) -> u32 {
    const MATRIX: &[((u32, u32), u32)] = &[
        ((0, 0), 8),
        ((4, 3), 9),
        ((4, 7), 10),
        ((5, 0), 11),
        ((5, 4), 12),
        ((6, 0), 13),
        ((6, 3), 14),
        ((6, 7), 15),
        ((7, 0), 16),
        ((7, 3), 17),
        ((7, 5), 18),
        ((7, 6), 19),
        ((8, 3), 20),
        ((8, 5), 21),
        ((8, 8), 22),
        ((8, 10), 23),
        ((8, 14), 24),
        ((9, 1), 25),
    ];
    MATRIX
        .iter()
        .take_while(|(since, _)| *since <= version)
        .last()
        .map_or(8, |(_, java)| *java)
}

/// The oldest Java a Gradle version runs on: Gradle 9 needs 17.
pub(super) fn gradle_min_java(version: (u32, u32)) -> u32 {
    if version >= (9, 0) { 17 } else { 8 }
}

/// `(8, 8)` from `distributionUrl=…/gradle-8.8-bin.zip`.
pub(super) fn gradle_version(properties: &str) -> Option<(u32, u32)> {
    let url = properties
        .lines()
        .find_map(|line| line.trim().strip_prefix("distributionUrl"))?;
    let after = url.rsplit('/').next()?.strip_prefix("gradle-")?;
    let number: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let mut parts = number.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().and_then(|part| part.parse().ok()).unwrap_or(0);
    Some((major, minor))
}

/// `8` from `1.8` or `8`, `17` from `17`; `None` for `${java.version}`.
fn java_level(raw: &str) -> Option<u32> {
    let raw = raw.trim().trim_matches(['\'', '"']).replace('_', ".");
    let raw = raw.strip_prefix("1.").unwrap_or(&raw);
    let digits: String = raw.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok().filter(|level| (5..=40).contains(level))
}

/// The Java levels a Gradle build file asks for.
pub(super) fn gradle_levels(text: &str) -> Vec<u32> {
    let mut levels = Vec::new();
    for (marker, stops_at) in [
        ("VERSION_", ")\n ,;"),
        ("jvmToolchain(", ")"),
        ("JavaLanguageVersion.of(", ")"),
    ] {
        for (at, _) in text.match_indices(marker) {
            let rest = &text[at + marker.len()..];
            let end = rest.find(|c| stops_at.contains(c)).unwrap_or(rest.len());
            levels.extend(java_level(&rest[..end]));
        }
    }
    for (at, marker) in text.match_indices("sourceCompatibility") {
        let rest = text[at + marker.len()..].trim_start();
        if let Some(value) = rest.strip_prefix('=') {
            let value = value.trim_start();
            let end = value.find(['\n', ';', ')']).unwrap_or(value.len());
            levels.extend(java_level(&value[..end]));
        }
    }
    levels
}

/// The Java levels a `pom.xml` asks for.
pub(super) fn maven_levels(pom: &str) -> Vec<u32> {
    let mut levels = Vec::new();
    for tag in [
        "maven.compiler.release",
        "maven.compiler.source",
        "maven.compiler.target",
        "java.version",
        "release",
    ] {
        let open = format!("<{tag}>");
        for (at, _) in pom.match_indices(&open) {
            let rest = &pom[at + open.len()..];
            if let Some(end) = rest.find("</") {
                levels.extend(java_level(&rest[..end]));
            }
        }
    }
    levels
}

/// What `repo`'s JDK must satisfy, read from the project at `build_dir`
/// (where its build is) and `root`.
pub(super) fn requirement(repo: &Repo, root: &Path, build_dir: &Path, floor: u32) -> Requirement {
    let read = |name: &str| {
        [build_dir, root]
            .iter()
            .find_map(|dir| std::fs::read_to_string(dir.join(name)).ok())
    };
    let mut min = floor;
    let mut max = None;
    let mut reasons = vec![format!("the servers need Java {floor}+")];
    let mut levels = Vec::new();
    match repo.build {
        Build::Gradle => {
            let wrapper = read("gradle/wrapper/gradle-wrapper.properties");
            match wrapper.as_deref().and_then(gradle_version) {
                Some(version) => {
                    let (ceiling, needs) = (gradle_max_java(version), gradle_min_java(version));
                    reasons.push(format!(
                        "wrapper pins Gradle {}.{}: runs on Java {needs}..{ceiling}",
                        version.0, version.1
                    ));
                    max = Some(ceiling);
                    min = min.max(needs);
                }
                None => reasons.push(
                    "no Gradle wrapper version: the system gradle is used and no ceiling applies"
                        .to_owned(),
                ),
            }
            for file in ["build.gradle", "build.gradle.kts"] {
                levels.extend(read(file).iter().flat_map(|text| gradle_levels(text)));
            }
        }
        Build::Maven => {
            reasons.push("Maven has no JDK ceiling".to_owned());
            levels.extend(read("pom.xml").iter().flat_map(|text| maven_levels(text)));
        }
    }
    if let Some(asked) = levels.into_iter().max() {
        reasons.push(format!("its build files ask for Java {asked}"));
        min = min.max(asked);
    }
    Requirement {
        project: repo.name.to_owned(),
        min,
        max,
        reasons,
    }
}

// --------------------------------------------------------------- discovery

/// Where JDKs may be, gathered from the machine ([`Places::of_machine`]) or
/// made up by a test.
#[derive(Default)]
pub(super) struct Places {
    pub(super) java_home: Option<PathBuf>,
    /// The `java` folder of sdkman's candidates.
    pub(super) sdkman: Option<PathBuf>,
    /// The output of `/usr/libexec/java_home -V`.
    pub(super) java_home_listing: String,
    /// Folders whose children are JDKs (or macOS bundles with
    /// `Contents/Home`), with the name they are reported under.
    pub(super) folders: Vec<(PathBuf, &'static str)>,
}

impl Places {
    pub(super) fn of_machine() -> Self {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        let sdkman = std::env::var_os("SDKMAN_CANDIDATES_DIR")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("SDKMAN_DIR").map(|dir| PathBuf::from(dir).join("candidates"))
            })
            .or_else(|| home.as_ref().map(|home| home.join(".sdkman/candidates")))
            .map(|candidates| candidates.join("java"));
        let listing = std::process::Command::new("/usr/libexec/java_home")
            .arg("-V")
            .output()
            .map(|output| String::from_utf8_lossy(&output.stderr).into_owned())
            .unwrap_or_default();
        let mut folders = vec![
            (
                PathBuf::from("/Library/Java/JavaVirtualMachines"),
                "JavaVirtualMachines",
            ),
            (PathBuf::from("/usr/lib/jvm"), "/usr/lib/jvm"),
        ];
        if let Some(home) = &home {
            folders.push((
                home.join("Library/Java/JavaVirtualMachines"),
                "JavaVirtualMachines",
            ));
            folders.push((home.join(".jdks"), "~/.jdks"));
        }
        Self {
            java_home: std::env::var_os("JAVA_HOME").map(PathBuf::from),
            sdkman,
            java_home_listing: listing,
            folders,
        }
    }
}

/// The JDK paths `java_home -V` lists: each line ends `"<name>" <path>`.
pub(super) fn java_home_paths(listing: &str) -> Vec<PathBuf> {
    listing
        .lines()
        .filter_map(|line| line.rsplit_once("\" ").map(|(_, path)| path.trim()))
        .filter(|path| path.starts_with('/'))
        .map(PathBuf::from)
        .collect()
}

/// The JDK at `home` (or in its `Contents/Home`), if there is one.
pub(super) fn read_jdk(home: &Path, origin: &'static str) -> Option<Jdk> {
    let home = [home.to_owned(), home.join("Contents/Home")]
        .into_iter()
        .find(|dir| dir.join("bin/java").is_file() && dir.join("release").is_file())?;
    let release = std::fs::read_to_string(home.join("release")).ok()?;
    let major = super::super::server::jdk_major(&release)?.parse().ok()?;
    let value = |key: &str| {
        release
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .map(|value| value.trim().trim_matches('"').to_owned())
    };
    let version = value("JAVA_RUNTIME_VERSION=").or_else(|| value("JAVA_VERSION="))?;
    Some(Jdk {
        home: std::fs::canonicalize(&home).unwrap_or(home),
        major,
        version,
        origin,
    })
}

/// Every JDK in `places`, once each (by real path), newest first.
pub(super) fn discover(places: &Places) -> Vec<Jdk> {
    let mut found: Vec<Jdk> = Vec::new();
    let mut add = |jdk: Option<Jdk>| {
        if let Some(jdk) = jdk
            && !found.iter().any(|known| known.home == jdk.home)
        {
            found.push(jdk);
        }
    };
    let children = |dir: &Path| {
        let mut children: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        children.sort();
        children
    };
    if let Some(home) = &places.java_home {
        add(read_jdk(home, "JAVA_HOME"));
    }
    if let Some(sdkman) = &places.sdkman {
        for child in children(sdkman) {
            // `current` is a link to one of the others.
            if child.file_name().is_some_and(|name| name != "current") {
                add(read_jdk(&child, "sdkman"));
            }
        }
    }
    for path in java_home_paths(&places.java_home_listing) {
        add(read_jdk(&path, "java_home"));
    }
    for (folder, origin) in &places.folders {
        for child in children(folder) {
            add(read_jdk(&child, origin));
        }
    }
    found.sort_by(|a, b| {
        b.major
            .cmp(&a.major)
            .then_with(|| b.version.cmp(&a.version))
    });
    found
}

// --------------------------------------------------------------- selection

/// An explicit choice: `21` is the newest installed Java 21, anything else
/// a JDK's home.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Override {
    Major(u32),
    Home(PathBuf),
}

impl Override {
    pub(super) fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        match text.parse() {
            _ if text.is_empty() => None,
            Ok(major) => Some(Self::Major(major)),
            Err(_) => Some(Self::Home(PathBuf::from(text))),
        }
    }
}

/// The override for `project`: `JDTLS_COMPAT_JDK_<PROJECT>`, else
/// `JDTLS_COMPAT_JDK`, else the catalog's.
pub(super) fn override_for(repo: &Repo) -> Option<(Override, String)> {
    let specific = format!(
        "JDTLS_COMPAT_JDK_{}",
        repo.name.to_ascii_uppercase().replace('-', "_")
    );
    for variable in [specific.as_str(), "JDTLS_COMPAT_JDK"] {
        if let Some(found) = std::env::var(variable)
            .ok()
            .and_then(|value| Override::parse(&value))
        {
            return Some((found, format!("{variable} says so")));
        }
    }
    repo.jdk
        .and_then(Override::parse)
        .map(|found| (found, "the catalog says so".to_owned()))
}

/// The newest of `installed` (newest first) that `requirement` allows and
/// `usable` accepts, or the message that names the project and what is
/// missing.
pub(super) fn choose(
    installed: &[Jdk],
    requirement: &Requirement,
    explicit: Option<(Override, String)>,
    usable: impl Fn(&Jdk) -> Result<(), String>,
) -> Result<Selection, String> {
    let project = &requirement.project;
    if let Some((choice, source)) = explicit {
        let jdk = match &choice {
            Override::Major(major) => installed
                .iter()
                .find(|jdk| jdk.major == *major)
                .cloned()
                .ok_or_else(|| {
                    format!(
                        "{project}: {source}: no installed JDK is Java {major}{}",
                        listing(installed)
                    )
                })?,
            Override::Home(home) => read_jdk(home, "override")
                .ok_or_else(|| format!("{project}: {source}: {} is no JDK", home.display()))?,
        };
        usable(&jdk).map_err(|problem| format!("{project}: {source}: {problem}"))?;
        let outside =
            if jdk.major < requirement.min || requirement.max.is_some_and(|max| jdk.major > max) {
                format!(
                    " (outside what the build allows, {}: not checked)",
                    requirement.range()
                )
            } else {
                String::new()
            };
        return Ok(Selection {
            jdk,
            why: format!("{source}{outside}"),
        });
    }
    let mut refused = Vec::new();
    for jdk in installed {
        if jdk.major < requirement.min || requirement.max.is_some_and(|max| jdk.major > max) {
            continue;
        }
        match usable(jdk) {
            Ok(()) => {
                return Ok(Selection {
                    jdk: jdk.clone(),
                    why: format!(
                        "newest installed within {}: {}",
                        requirement.range(),
                        requirement.reasons.join("; ")
                    ),
                });
            }
            Err(problem) => refused.push(format!("{} refused: {problem}", jdk.describe())),
        }
    }
    Err(format!(
        "{project}: needs a JDK of {} ({}) and none is installed{}{}. Install one \
         (sdkman: `sdk install java <version>-tem`) or name a JDK with \
         JDTLS_COMPAT_JDK_{}=<major or path>",
        requirement.range(),
        requirement.reasons.join("; "),
        listing(installed),
        if refused.is_empty() {
            String::new()
        } else {
            format!("; {}", refused.join("; "))
        },
        project.to_ascii_uppercase().replace('-', "_")
    ))
}

fn listing(installed: &[Jdk]) -> String {
    if installed.is_empty() {
        return " (no JDK found at all)".to_owned();
    }
    format!(
        " (installed: {})",
        installed
            .iter()
            .map(|jdk| format!("{} [{}]", jdk.describe(), jdk.origin))
            .collect::<Vec<_>>()
            .join(", ")
    )
}

/// The JDK for `repo`, whose clone is at `project`, from `installed`, with
/// the sources check every JDK of a comparison must pass.
pub(super) fn select(
    repo: &Repo,
    project: &Path,
    build_dir: &Path,
    installed: &[Jdk],
) -> Result<Selection, String> {
    let requirement = requirement(repo, project, build_dir, SERVER_FLOOR);
    choose(installed, &requirement, override_for(repo), |jdk| {
        super::super::compat::sources_problem(&jdk.home)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jdk(major: u32) -> Jdk {
        Jdk {
            home: PathBuf::from(format!("/jdks/{major}")),
            major,
            version: format!("{major}.0.1"),
            origin: "test",
        }
    }

    fn needs(min: u32, max: Option<u32>) -> Requirement {
        Requirement {
            project: "demo".to_owned(),
            min,
            max,
            reasons: vec!["because".to_owned()],
        }
    }

    fn pick(installed: &[Jdk], requirement: &Requirement) -> Result<u32, String> {
        choose(installed, requirement, None, |_| Ok(())).map(|selection| selection.jdk.major)
    }

    #[test]
    fn gradle_matrix_follows_the_compatibility_table() {
        for (version, java) in [
            ((3, 0), 8),
            ((4, 3), 9),
            ((7, 2), 16),
            ((7, 3), 17),
            ((8, 4), 20),
            ((8, 5), 21),
            ((8, 7), 21),
            ((8, 8), 22),
            ((8, 9), 22),
            ((8, 10), 23),
            ((8, 13), 23),
            ((8, 14), 24),
            ((9, 0), 24),
            ((9, 1), 25),
            ((9, 4), 25),
        ] {
            assert_eq!(gradle_max_java(version), java, "Gradle {version:?}");
        }
        assert_eq!(gradle_min_java((8, 14)), 8);
        assert_eq!(gradle_min_java((9, 0)), 17);
    }

    #[test]
    fn the_wrapper_names_the_gradle_version() {
        let properties = "distributionBase=GRADLE_USER_HOME\n\
            distributionUrl=https\\://services.gradle.org/distributions/gradle-8.8-bin.zip\n";
        assert_eq!(gradle_version(properties), Some((8, 8)));
        assert_eq!(
            gradle_version("distributionUrl=https://x/gradle-9.0.0-all.zip"),
            Some((9, 0))
        );
        assert_eq!(
            gradle_version("distributionUrl=https://x/gradle-8.14.3-bin.zip"),
            Some((8, 14))
        );
        assert_eq!(gradle_version("distributionUrl=https://x/other.zip"), None);
        assert_eq!(gradle_version("nothing"), None);
    }

    #[test]
    fn build_files_name_the_level_they_ask_for() {
        assert_eq!(java_level("1.8"), Some(8));
        assert_eq!(java_level(" 17 "), Some(17));
        assert_eq!(java_level("'11'"), Some(11));
        assert_eq!(java_level("${java.version}"), None);
        let gradle = "sourceCompatibility = '1.8'\n\
            java { toolchain { languageVersion = JavaLanguageVersion.of(17) } }\n\
            kotlin { jvmToolchain(21) }\n\
            targetCompatibility = JavaVersion.VERSION_1_9\n";
        let mut levels = gradle_levels(gradle);
        levels.sort();
        assert_eq!(levels, vec![8, 9, 17, 21]);
        let pom = "<properties><java.version>11</java.version>\
            <maven.compiler.source>1.8</maven.compiler.source>\
            <maven.compiler.target>${x}</maven.compiler.target></properties>";
        let mut levels = maven_levels(pom);
        levels.sort();
        assert_eq!(levels, vec![8, 11]);
    }

    #[test]
    fn the_newest_jdk_the_build_allows_is_chosen() {
        let installed = [jdk(25), jdk(21), jdk(17)];
        // Gradle 8.8 does not run on Java 25: the reported failure.
        assert_eq!(pick(&installed, &needs(21, Some(22))), Ok(21));
        assert_eq!(pick(&installed, &needs(17, Some(25))), Ok(25));
        assert_eq!(pick(&installed, &needs(21, None)), Ok(25));
        assert_eq!(pick(&installed, &needs(8, Some(17))), Ok(17));
    }

    #[test]
    fn a_missing_jdk_is_named_with_its_project_and_what_is_installed() {
        let error = pick(&[jdk(25)], &needs(21, Some(22))).unwrap_err();
        assert!(
            error.starts_with("demo: needs a JDK of Java 21..22"),
            "{error}"
        );
        assert!(error.contains("because"), "{error}");
        assert!(error.contains("25.0.1 (/jdks/25)"), "{error}");
        assert!(error.contains("JDTLS_COMPAT_JDK_DEMO"), "{error}");
        let error = pick(&[], &needs(21, None)).unwrap_err();
        assert!(error.contains("no JDK found at all"), "{error}");
    }

    #[test]
    fn a_jdk_without_its_sources_is_skipped_and_said_so() {
        let installed = [jdk(22), jdk(21)];
        let picked = choose(&installed, &needs(21, Some(22)), None, |jdk| {
            if jdk.major == 22 {
                Err("no src.zip".to_owned())
            } else {
                Ok(())
            }
        })
        .unwrap();
        assert_eq!(picked.jdk.major, 21);
        let error = choose(&installed, &needs(21, Some(22)), None, |_| {
            Err("no src.zip".to_owned())
        })
        .unwrap_err();
        assert!(
            error.contains("22.0.1 (/jdks/22) refused: no src.zip"),
            "{error}"
        );
    }

    #[test]
    fn an_override_wins_over_the_build() {
        let installed = [jdk(25), jdk(21)];
        let said = || "the catalog says so".to_owned();
        let picked = choose(
            &installed,
            &needs(21, Some(22)),
            Some((Override::Major(25), said())),
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(picked.jdk.major, 25);
        assert!(
            picked.why.contains("outside what the build allows"),
            "{}",
            picked.why
        );
        let error = choose(
            &installed,
            &needs(21, None),
            Some((Override::Major(17), said())),
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(
            error.starts_with("demo: the catalog says so: no installed JDK is Java 17"),
            "{error}"
        );
        assert_eq!(Override::parse("21"), Some(Override::Major(21)));
        assert_eq!(
            Override::parse("/x/jdk"),
            Some(Override::Home("/x/jdk".into()))
        );
        assert_eq!(Override::parse("  "), None);
    }

    #[test]
    fn the_environment_puts_the_jdk_first() {
        let selection = Selection {
            jdk: jdk(21),
            why: String::new(),
        };
        let environment = selection.environment(Some("/usr/bin:/bin".into()));
        assert_eq!(
            environment[0],
            ("JAVA_HOME".to_owned(), "/jdks/21".to_owned())
        );
        assert_eq!(
            environment[1],
            ("PATH".to_owned(), "/jdks/21/bin:/usr/bin:/bin".to_owned())
        );
    }

    #[test]
    fn java_home_lists_its_paths() {
        let listing = "Matching Java Virtual Machines (2):\n    \
            21.0.1 (arm64) \"Eclipse Adoptium\" - \"Eclipse Temurin 21\" /Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home\n    \
            17.0.2 (arm64) \"Oracle Corporation\" - \"OpenJDK 17.0.2\" /Users/me/My JDKs/17/Contents/Home\n\n\
            /Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home\n";
        assert_eq!(
            java_home_paths(listing),
            vec![
                PathBuf::from("/Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home"),
                PathBuf::from("/Users/me/My JDKs/17/Contents/Home"),
            ]
        );
    }

    fn install(dir: &Path, version: &str) {
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        std::fs::write(dir.join("bin/java"), "").unwrap();
        std::fs::write(
            dir.join("release"),
            format!("JAVA_VERSION=\"{version}\"\nJAVA_RUNTIME_VERSION=\"{version}+9\"\n"),
        )
        .unwrap();
    }

    #[test]
    fn installed_jdks_are_found_once_each_newest_first() {
        let root = tempfile::tempdir().unwrap();
        let sdkman = root.path().join("sdkman/java");
        install(&sdkman.join("21.0.13.0+9-tem"), "21.0.13");
        install(&sdkman.join("25.0.5.0+8-tem"), "25.0.5");
        std::os::unix::fs::symlink(sdkman.join("25.0.5.0+8-tem"), sdkman.join("current")).unwrap();
        // A macOS bundle, a plain JDK folder, a non-JDK, and JAVA_HOME
        // repeating one already found.
        let folder = root.path().join("vms");
        install(&folder.join("temurin-17.jdk/Contents/Home"), "17.0.2");
        install(&folder.join("plain-11"), "11.0.1");
        std::fs::create_dir_all(folder.join("not-a-jdk")).unwrap();
        let found = discover(&Places {
            java_home: Some(sdkman.join("21.0.13.0+9-tem")),
            sdkman: Some(sdkman),
            java_home_listing: String::new(),
            folders: vec![(folder, "vms")],
        });
        let majors: Vec<_> = found.iter().map(|jdk| (jdk.major, jdk.origin)).collect();
        assert_eq!(
            majors,
            vec![(25, "sdkman"), (21, "JAVA_HOME"), (17, "vms"), (11, "vms")]
        );
        assert_eq!(found[1].version, "21.0.13+9");
    }

    #[test]
    fn a_requirement_is_read_from_the_project() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("gradle/wrapper")).unwrap();
        std::fs::write(
            root.path().join("gradle/wrapper/gradle-wrapper.properties"),
            "distributionUrl=https\\://services.gradle.org/distributions/gradle-8.8-bin.zip\n",
        )
        .unwrap();
        std::fs::write(
            root.path().join("build.gradle.kts"),
            "kotlin { jvmToolchain(17) }",
        )
        .unwrap();
        let repo = Repo {
            name: "demo",
            language: super::super::catalog::Language::Kotlin,
            url: "",
            rev: "",
            build: Build::Gradle,
            remove: &[],
            jdk: None,
        };
        let found = requirement(&repo, root.path(), root.path(), SERVER_FLOOR);
        assert_eq!((found.min, found.max), (21, Some(22)));
        assert!(
            found
                .reasons
                .iter()
                .any(|reason| reason.contains("Gradle 8.8"))
        );
        let maven = Repo {
            build: Build::Maven,
            ..repo
        };
        std::fs::write(
            root.path().join("pom.xml"),
            "<java.version>25</java.version>",
        )
        .unwrap();
        let found = requirement(&maven, root.path(), root.path(), SERVER_FLOOR);
        assert_eq!((found.min, found.max), (25, None));
    }
}
