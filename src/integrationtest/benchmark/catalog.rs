//! The projects the comparison is run on.
//!
//! Each is a real Java or Kotlin project, cloned at a fixed tag where it
//! has one, so two runs ask the same questions of the same code. The list
//! is short on purpose: the reference server (jdtls for Java, the Kotlin
//! LSP for Kotlin) imports each one before it answers anything, and that
//! is most of a run's time.

/// The language of a project, which decides the source files that are
/// asked about and the server javak-lsp is compared with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Language {
    Java,
    Kotlin,
}

impl Language {
    /// What `JDTLS_COMPAT_LANGUAGE` calls it.
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Java => "java",
            Self::Kotlin => "kotlin",
        }
    }

    pub(super) fn parse(text: &str) -> Result<Self, String> {
        match text.to_ascii_lowercase().as_str() {
            "java" => Ok(Self::Java),
            "kotlin" => Ok(Self::Kotlin),
            other => Err(format!("`{other}` is not a language (java or kotlin)")),
        }
    }

    /// The extension of its source files.
    pub(super) fn extension(self) -> &'static str {
        match self {
            Self::Java => "java",
            Self::Kotlin => "kt",
        }
    }

    /// Where production code sits in a Maven or Gradle project.
    pub(super) fn main_sources(self) -> &'static str {
        match self {
            Self::Java => "src/main/java/",
            Self::Kotlin => "src/main/kotlin/",
        }
    }
}

/// The build tool that fetches a project's libraries before either server
/// starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Build {
    Maven,
    Gradle,
}

pub(super) struct Repo {
    /// What the report calls it, and what `JDTLS_COMPAT_REPOS` selects.
    pub(super) name: &'static str,
    pub(super) language: Language,
    pub(super) url: &'static str,
    /// A tag or a branch: `git clone --branch` takes either.
    pub(super) rev: &'static str,
    pub(super) build: Build,
    /// Files removed after the clone, below the project root: a project
    /// with both a `pom.xml` and a `build.gradle` is made one of the two,
    /// so both servers import it the same way.
    pub(super) remove: &'static [&'static str],
    /// The JDK both servers and the build tool run on, when the one the
    /// build allows ([`super::jdk`]) is not the right one: a Java major
    /// (`"21"`) or a JDK's home. `JDTLS_COMPAT_JDK_<PROJECT>` wins over it.
    pub(super) jdk: Option<&'static str>,
}

pub(super) const REPOS: &[Repo] = &[
    // Repo {
    //     name: "javapoet",
    //     language: Language::Java,
    //     url: "https://github.com/square/javapoet",
    //     rev: "javapoet-1.13.0",
    //     build: Build::Maven,
    //     remove: &[],
    // },
    // Repo {
    //     name: "commons-cli",
    //     language: Language::Java,
    //     url: "https://github.com/apache/commons-cli",
    //     rev: "rel/commons-cli-1.9.0",
    //     build: Build::Maven,
    //     remove: &[],
    // },
    Repo {
        name: "jsoup",
        language: Language::Java,
        url: "https://github.com/jhy/jsoup",
        rev: "jsoup-1.17.2",
        build: Build::Maven,
        remove: &[],
        jdk: None,
    },
    // A multi-module Maven project (five modules that depend on each
    // other) built on Spring Boot, Spring Data JPA and Lombok. Its only
    // tag, v2.7, is years behind master, so master is asked.
    Repo {
        name: "eladmin",
        language: Language::Java,
        url: "https://github.com/elunez/eladmin",
        rev: "master",
        build: Build::Maven,
        remove: &[],
        jdk: None,
    },
    // Repo {
    //     name: "spring-petclinic",
    //     language: Language::Java,
    //     url: "https://github.com/spring-projects/spring-petclinic",
    //     rev: "main",
    //     build: Build::Gradle,
    //     remove: &["pom.xml"],
    // },
    // The Kotlin projects: Kotlin only (no Java in the production code),
    // plain Kotlin/JVM (not multiplatform, so the Kotlin LSP imports them
    // as a JVM project), Gradle. Compared with the Kotlin LSP, since jdtls
    // does not read Kotlin.
    //
    // A single module of about 580 production files (40k lines) that
    // uses the Kotlin compiler as a library.
    Repo {
        name: "konsist",
        language: Language::Kotlin,
        url: "https://github.com/LemonAppDev/konsist",
        rev: "v0.18.1",
        build: Build::Gradle,
        remove: &[],
        jdk: None,
    },
    // Nine Gradle modules (an assertion library and its integrations
    // with Jackson, MockK, Arrow and Spring) of about 110 files.
    Repo {
        name: "strikt",
        language: Language::Kotlin,
        url: "https://github.com/robfletcher/strikt",
        rev: "v0.35.1",
        build: Build::Gradle,
        remove: &[],
        jdk: None,
    },
];
