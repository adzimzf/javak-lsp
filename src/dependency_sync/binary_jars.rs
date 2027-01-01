//! Which mounted library jars a Kotlin request must show from the class
//! file, as the Kotlin LSP does: the ones javak made from it, and the
//! published sources jars of Gradle libraries that the Kotlin LSP's build
//! import does not attach.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::{BuildTool, DependencyManifest};

impl DependencyManifest {
    /// Module directory → the library jars (sources, decompiled) that only
    /// its test classpaths bring, so its main sources do not see them.
    pub(crate) fn test_only_jars(&self) -> HashMap<PathBuf, HashSet<PathBuf>> {
        let mut found: HashMap<PathBuf, HashSet<PathBuf>> = HashMap::new();
        for dependency in &self.dependencies {
            for module in &dependency.test_only_in {
                found.entry(module.clone()).or_default().extend(
                    [&dependency.sources, &dependency.decompiled]
                        .into_iter()
                        .flatten()
                        .cloned(),
                );
            }
        }
        found
    }

    /// Mounted jar → binary jar, for each jar that needs a class view.
    /// Reads at most one Gradle Module Metadata file for each library.
    pub(crate) fn class_view_jars(&self) -> HashMap<PathBuf, PathBuf> {
        let gradle = self.build_tool == BuildTool::GRADLE_NAME;
        let mut found = HashMap::new();
        for dependency in &self.dependencies {
            let Some(binary) = &dependency.jar else {
                continue;
            };
            if let Some(decompiled) = &dependency.decompiled {
                found.insert(decompiled.clone(), binary.clone());
            }
            if let Some(sources) = &dependency.sources
                && gradle
                && lacks_sources_variant(binary, &dependency.coordinate)
            {
                found.insert(sources.clone(), binary.clone());
            }
        }
        found
    }
}

/// The parts of a Gradle Module Metadata file read here.
#[derive(Deserialize)]
struct ModuleMetadata {
    #[serde(default)]
    variants: Vec<Variant>,
}

#[derive(Deserialize)]
struct Variant {
    #[serde(default)]
    attributes: Attributes,
}

#[derive(Default, Deserialize)]
struct Attributes {
    #[serde(rename = "org.gradle.category")]
    category: Option<String>,
    #[serde(rename = "org.gradle.docstype")]
    docstype: Option<String>,
}

/// Whether the library of `binary` has a `.module` file that offers no
/// sources variant. A library without one (POM only) keeps its sources.
fn lacks_sources_variant(binary: &Path, coordinate: &str) -> bool {
    module_metadata(binary, coordinate).is_some_and(|module| {
        !module.variants.iter().any(|variant| {
            variant.attributes.category.as_deref() == Some("documentation")
                && variant.attributes.docstype.as_deref() == Some("sources")
        })
    })
}

/// `<artifact>-<version>.module` of the library of `binary`. The Gradle
/// cache keeps each file of a version in its own hash directory
/// (`<version>/<sha1>/<file>`), a Maven repository all in one
/// (`<artifact>/<version>/<file>`): either way it is in a directory beside
/// the jar's, or in the jar's.
fn module_metadata(binary: &Path, coordinate: &str) -> Option<ModuleMetadata> {
    let mut parts = coordinate.split(':').skip(1);
    let name = format!("{}-{}.module", parts.next()?, parts.next()?);
    let siblings = std::fs::read_dir(binary.parent()?.parent()?).ok()?;
    let text = siblings
        .flatten()
        .find_map(|entry| std::fs::read_to_string(entry.path().join(&name)).ok())?;
    serde_json::from_str(&text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dependency_sync::ResolvedDependency;

    const SOURCES_VARIANT: &str = r#"{"variants":[
        {"name":"apiElements","attributes":{"org.gradle.category":"library","org.gradle.jvm.version":8}},
        {"name":"sourcesElements","attributes":{"org.gradle.category":"documentation","org.gradle.docstype":"sources"}}]}"#;
    const NO_SOURCES_VARIANT: &str = r#"{"variants":[
        {"name":"apiElements","attributes":{"org.gradle.category":"library"}},
        {"name":"javadocElements","attributes":{"org.gradle.category":"documentation","org.gradle.docstype":"javadoc"}}]}"#;

    /// A library in the Gradle cache's layout, its `.module` (when there is
    /// one) in a hash directory beside the jar's.
    fn library(root: &Path, module: Option<&str>) -> ResolvedDependency {
        let version = root.join("com.acme/box/1.0");
        std::fs::create_dir_all(version.join("aaaa")).unwrap();
        std::fs::create_dir_all(version.join("bbbb")).unwrap();
        if let Some(module) = module {
            std::fs::write(version.join("bbbb/box-1.0.module"), module).unwrap();
        }
        ResolvedDependency {
            coordinate: "com.acme:box:1.0".to_owned(),
            jar: Some(version.join("aaaa/box-1.0.jar")),
            sources: Some(root.join("box-1.0-sources.jar")),
            decompiled: None,
            test_only_in: Vec::new(),
        }
    }

    fn views(build_tool: &str, dependency: ResolvedDependency) -> HashMap<PathBuf, PathBuf> {
        DependencyManifest {
            format: super::super::MANIFEST_FORMAT,
            fingerprint: String::new(),
            build_tool: build_tool.to_owned(),
            dependencies: vec![dependency],
            incomplete_sources: false,
            saved_at: 0,
            modules: Vec::new(),
            sources_retries: 0,
            problems: Default::default(),
        }
        .class_view_jars()
    }

    #[test]
    fn a_jar_made_from_the_class_files_needs_a_class_view() {
        let directory = tempfile::tempdir().unwrap();
        let mut dependency = library(directory.path(), None);
        dependency.sources = None;
        dependency.decompiled = Some(directory.path().join("box-decompiled-sources.jar"));
        let binary = dependency.jar.clone().unwrap();
        let decompiled = dependency.decompiled.clone().unwrap();
        for tool in [BuildTool::GRADLE_NAME, BuildTool::MAVEN_NAME] {
            let found = views(tool, dependency.clone());
            assert_eq!(found, HashMap::from([(decompiled.clone(), binary.clone())]));
        }
    }

    #[test]
    fn only_the_missing_sources_jar_of_a_pom_library_needs_a_class_view() {
        let directory = tempfile::tempdir().unwrap();
        let mut dependency = library(directory.path(), None);
        dependency.decompiled = Some(directory.path().join("box-missing-sources.jar"));
        let binary = dependency.jar.clone().unwrap();
        let missing = dependency.decompiled.clone().unwrap();
        let found = views(BuildTool::GRADLE_NAME, dependency);
        assert_eq!(found, HashMap::from([(missing, binary)]));
    }

    #[test]
    fn gradle_metadata_without_a_sources_variant_gives_a_class_view() {
        let directory = tempfile::tempdir().unwrap();
        let dependency = library(directory.path(), Some(NO_SOURCES_VARIANT));
        let binary = dependency.jar.clone().unwrap();
        let sources = dependency.sources.clone().unwrap();
        let found = views(BuildTool::GRADLE_NAME, dependency.clone());
        assert_eq!(found, HashMap::from([(sources, binary)]));
        // A Maven project attaches the sources jar all the same.
        assert!(views(BuildTool::MAVEN_NAME, dependency).is_empty());
    }

    #[test]
    fn a_sources_variant_or_no_gradle_metadata_keeps_the_sources() {
        for module in [Some(SOURCES_VARIANT), None, Some("not json")] {
            let directory = tempfile::tempdir().unwrap();
            let dependency = library(directory.path(), module);
            assert!(views(BuildTool::GRADLE_NAME, dependency).is_empty());
        }
    }
}
