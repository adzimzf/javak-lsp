use std::collections::HashMap;
use std::path::{Path, PathBuf};

use super::*;

fn write(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

fn modules(projects: &Projects, root: &Path) -> Vec<String> {
    let mut dirs: Vec<String> = projects
        .modules
        .iter()
        .map(|module| relative(&module.dir, root))
        .collect();
    dirs.sort();
    dirs
}

fn relative(path: &Path, root: &Path) -> String {
    let below = path
        .strip_prefix(root)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    if below.is_empty() {
        ".".to_owned()
    } else {
        below
    }
}

fn root_of(projects: &Projects, root: &Path, file: &str, language: Language) -> Option<String> {
    projects
        .source_root_of(&root.join(file), language)
        .map(|dir| relative(dir, root))
}

const PARENT_POM: &str = r#"<project>
  <properties><maven.compiler.release>17</maven.compiler.release></properties>
  <modules>
    <module>core</module>
    <module>./tools/cli</module>
    <!-- <module>gone</module> -->
  </modules>
  <profiles><profile><modules><module>extra</module></modules></profile></profiles>
</project>"#;

#[test]
fn a_maven_parent_brings_its_modules_their_own_source_roots_and_its_level() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "pom.xml", PARENT_POM);
    write(
        root,
        "core/pom.xml",
        "<project><modules><module>nested</module></modules></project>",
    );
    write(root, "core/nested/pom.xml", "<project/>");
    write(
        root,
        "tools/cli/pom.xml",
        "<project><properties><maven.compiler.release>21</maven.compiler.release></properties>\
         <build><sourceDirectory>${project.basedir}/src/java</sourceDirectory>\
         <testSourceDirectory>tests</testSourceDirectory></build></project>",
    );
    write(root, "extra/pom.xml", "<project/>");
    write(root, "gone/pom.xml", "<project/>");

    let projects = Projects::discover(root);
    assert_eq!(
        modules(&projects, root),
        [".", "core", "core/nested", "extra", "tools/cli"],
        "every module a parent lists, profiles included; not a commented one"
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "core/src/main/java/a/A.java",
            Language::Java
        )
        .as_deref(),
        Some("core/src/main/java")
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "core/nested/src/test/java/a/A.java",
            Language::Java
        )
        .as_deref(),
        Some("core/nested/src/test/java"),
        "the innermost module's root, not its parent's"
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "tools/cli/src/java/a/A.java",
            Language::Java
        )
        .as_deref(),
        Some("tools/cli/src/java"),
        "<sourceDirectory>, with ${{project.basedir}}"
    );
    assert_eq!(
        root_of(&projects, root, "tools/cli/tests/a/A.java", Language::Java).as_deref(),
        Some("tools/cli/tests")
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "tools/cli/src/main/java/a/A.java",
            Language::Java
        ),
        None,
        "a replaced default is no root"
    );
    let level = |file: &str| projects.java_level_of(&root.join(file));
    assert_eq!(
        level("core/src/main/java/A.java"),
        Some(17),
        "inherited from the parent"
    );
    assert_eq!(
        level("core/nested/src/main/java/A.java"),
        Some(17),
        "through two parents"
    );
    assert_eq!(
        level("tools/cli/src/java/A.java"),
        Some(21),
        "a module's own level"
    );
}

#[test]
fn a_gradle_settings_file_includes_its_projects_where_it_says_they_are() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(
        root,
        "settings.gradle.kts",
        r#"rootProject.name = "shop"
// include(":commented")
include(":app", ":services:api")
include(
    ":libs:moved",
)
project(":libs:moved").projectDir = file("third_party/moved")
includeBuild("build-logic")
"#,
    );
    write(
        root,
        "build.gradle.kts",
        "java { sourceCompatibility = JavaVersion.VERSION_11 }",
    );
    write(
        root,
        "services/api/build.gradle.kts",
        "java { toolchain { languageVersion.set(JavaLanguageVersion.of(21)) } }",
    );
    write(
        root,
        "build-logic/settings.gradle",
        "include 'conventions',\n    'checks'\n",
    );
    write(root, "groovy/settings.gradle", "include 'one'");

    let projects = Projects::discover(root);
    assert_eq!(
        modules(&projects, root),
        [
            ".",
            "app",
            "build-logic",
            "build-logic/checks",
            "build-logic/conventions",
            "services/api",
            "third_party/moved",
        ],
        "a build inside a build is its own to describe: groovy/ is not one"
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "services/api/src/main/java/a/A.java",
            Language::Java
        )
        .as_deref(),
        Some("services/api/src/main/java")
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "third_party/moved/src/main/java/A.java",
            Language::Java
        )
        .as_deref(),
        Some("third_party/moved/src/main/java")
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "app/src/main/kotlin/A.kt",
            Language::Kotlin
        )
        .as_deref(),
        Some("app/src/main/kotlin")
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "app/src/main/kotlin/A.java",
            Language::Java
        ),
        None,
        "Java is not compiled from a Kotlin root"
    );
    let level = |file: &str| projects.java_level_of(&root.join(file));
    assert_eq!(
        level("app/src/main/java/A.java"),
        Some(11),
        "the root build's level"
    );
    assert_eq!(level("services/api/src/main/java/A.java"), Some(21));
}

#[test]
fn independent_builds_side_by_side_are_each_found() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "services/billing/pom.xml", "<project/>");
    write(root, "services/search/build.gradle", "");
    write(root, "services/billing/target/pom.xml", "<project/>");
    write(root, "node_modules/x/pom.xml", "<project/>");
    write(root, "a/b/c/d/e/f/pom.xml", "<project/>");

    let projects = Projects::discover(root);
    assert_eq!(
        modules(&projects, root),
        ["services/billing", "services/search"],
        "not build output, node_modules, or deeper than jdtls looks"
    );
    assert_eq!(
        root_of(&projects, root, "src/main/java/A.java", Language::Java),
        None,
        "a file outside every build is on no source root"
    );
}

#[test]
fn a_workspace_without_a_build_is_one_module() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let projects = Projects::discover(root);
    assert_eq!(modules(&projects, root), ["."]);
    assert_eq!(
        root_of(&projects, root, "src/main/java/a/A.java", Language::Java).as_deref(),
        Some("src/main/java")
    );
}

#[test]
fn what_gradle_reports_replaces_what_the_files_suggest() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle", "include ':app'");
    let mut projects = Projects::discover(root);
    let at = |path: &str| -> PathBuf { root.join(path) };
    projects.apply_reported(&[
        ReportedModule {
            dir: at("app"),
            java: vec![at("app/src"), at("app/generated")],
            kotlin: vec![at("app/src"), at("app/kt")],
            java_level: Some("17".to_owned()),
        },
        ReportedModule {
            dir: at("plugin-added"),
            java: vec![at("plugin-added/src/main/java")],
            kotlin: Vec::new(),
            java_level: None,
        },
    ]);
    assert_eq!(
        root_of(&projects, root, "app/src/a/A.java", Language::Java).as_deref(),
        Some("app/src")
    );
    assert_eq!(
        root_of(
            &projects,
            root,
            "app/src/main/java/a/A.java",
            Language::Java
        )
        .as_deref(),
        Some("app/src"),
        "the default is gone: the package starts at app/src"
    );
    assert_eq!(
        root_of(&projects, root, "app/kt/A.java", Language::Java),
        None
    );
    assert_eq!(
        root_of(&projects, root, "app/kt/A.kt", Language::Kotlin).as_deref(),
        Some("app/kt")
    );
    assert_eq!(projects.java_level_of(&at("app/src/A.java")), Some(17));
    assert_eq!(
        root_of(
            &projects,
            root,
            "plugin-added/src/main/java/A.java",
            Language::Java
        )
        .as_deref(),
        Some("plugin-added/src/main/java"),
        "a project the settings file did not show"
    );
}

#[test]
fn the_names_a_settings_file_includes_are_read_in_both_dialects() {
    let settings = settings_without_comments(
        "include 'a', \"b\"\ninclude(\":c:d\") // include ':e'\nincludeFlat 'f'\nincludeBuild '../g'\n/* include 'h' */",
    );
    assert_eq!(included(&settings, "include"), ["a", "b", ":c:d"]);
    assert_eq!(included(&settings, "includeFlat"), ["f"]);
    assert_eq!(included(&settings, "includeBuild"), ["../g"]);
}

#[test]
fn a_source_directory_the_settings_file_does_not_include_is_outside_the_build() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "settings.gradle.kts", "include(\"core\")");
    write(root, "nested/settings.gradle", "");
    let projects = Projects::discover(root);
    let outside = |file: &str| projects.outside_build(&root.join(file));
    assert!(outside("extra/src/main/kotlin/a/A.kt"));
    assert!(outside("libs/extra/src/test/java/a/A.kt"));
    assert!(!outside("core/src/main/kotlin/a/A.kt"));
    assert!(!outside("src/main/kotlin/a/A.kt"));
    assert!(!outside("src/custom/src/main/kotlin/A.kt"));
    assert!(!outside("buildSrc/src/main/kotlin/A.kt"));
    assert!(!outside("nested/src/main/kotlin/A.kt"));
    assert!(!outside("extra/A.kt"));
}

#[test]
fn a_module_sees_the_sources_of_the_modules_its_build_file_names() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "settings.gradle.kts", "include(\"app\", \"core\", \"util\", \"lone\")");
    write(root, "app/build.gradle.kts", "dependencies { implementation(project(\":core\")) }");
    write(root, "core/build.gradle.kts", "dependencies { api(projects.util) }");
    write(root, "util/build.gradle.kts", "");
    write(root, "lone/build.gradle.kts", "");
    let projects = Projects::discover(root);
    let sees = |from: &str, declaring: &str| projects.sees(&root.join(from), &root.join(declaring));
    let app = "app/src/main/kotlin/A.kt";
    assert!(sees(app, "app/src/test/kotlin/B.kt"));
    assert!(sees(app, "core/src/main/kotlin/C.kt"));
    // `util` comes through the `api` dependency of `core`.
    assert!(sees(app, "util/src/main/kotlin/U.kt"));
    assert!(!sees(app, "lone/src/main/kotlin/L.kt"));
    assert!(!sees("core/src/main/kotlin/C.kt", app));
    // A directory the settings file does not include.
    assert!(!sees(app, "extra/src/main/kotlin/E.kt"));
}

#[test]
fn a_main_source_set_does_not_see_what_only_the_tests_depend_on() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "settings.gradle.kts", "include(\"app\", \"core\", \"fixtures\")");
    write(
        root,
        "app/build.gradle.kts",
        "dependencies {\n    implementation(testFixtures(project(\":core\")))\n    testImplementation(project(\":fixtures\"))\n}\n",
    );
    write(root, "core/build.gradle.kts", "");
    write(root, "fixtures/build.gradle.kts", "");
    let projects = Projects::discover(root);
    let sees = |from: &str, declaring: &str| projects.sees(&root.join(from), &root.join(declaring));
    let fixture = "fixtures/src/main/kotlin/F.kt";
    assert!(!sees("app/src/main/kotlin/A.kt", fixture));
    assert!(!sees("app/src/jvmMain/kotlin/A.kt", fixture));
    assert!(sees("app/src/test/kotlin/B.kt", fixture));
    assert!(sees("app/src/integrationTest/kotlin/B.kt", fixture));
    assert!(sees("app/src/main/kotlin/A.kt", "core/src/main/kotlin/C.kt"));
}

#[test]
fn a_module_with_a_build_file_of_its_own_name_still_has_its_dependencies() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    // The form of strikt's settings file.
    write(
        root,
        "settings.gradle.kts",
        "rootProject.name = \"strikt\"\n\
         include(\n  \"strikt-core\",\n  \"extra\",\n  \"web\",\n  \"cli\"\n)\n\
         rootProject.children.forEach {\n  it.buildFileName = \"${it.name}.gradle.kts\"\n}\n\
         project(\":web\").buildFileName = \"page.gradle\"\n\
         project(\":cli\").buildFileName = \"${it.name.removePrefix(\"c\")}.gradle\"\n",
    );
    write(root, "strikt-core/strikt-core.gradle.kts", "");
    write(
        root,
        "extra/extra.gradle.kts",
        "dependencies { implementation(project(\":strikt-core\")) }",
    );
    write(root, "web/page.gradle", "implementation project(':extra')");
    write(root, "web/other.gradle", "");
    write(root, "cli/li.gradle", "implementation project(':web')");
    let projects = Projects::discover(root);
    let sees = |from: &str, declaring: &str| {
        let file = |module: &str| root.join(module).join("src/main/kotlin/A.kt");
        projects.sees(&file(from), &file(declaring))
    };
    assert!(sees("extra", "strikt-core"));
    assert!(!sees("strikt-core", "extra"), "no dependency on it");
    assert!(sees("web", "extra"), "a name given to one project");
    assert!(!sees("web", "cli"));
    assert!(sees("cli", "web"), "the only build script of the directory");
    assert!(!sees("cli", "extra"));
}

fn in_other_build(projects: &Projects, root: &Path, file: &str) -> bool {
    projects.in_other_build(&root.join(file), &mut HashMap::new())
}

#[test]
fn a_nested_gradle_build_is_another_build() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle.kts", "include(\"app\")");
    write(root, "app/build.gradle.kts", "");
    write(root, "app/nested/settings.gradle.kts", "");
    write(root, "app/nested/sub/src/main/kotlin/A.kt", "");
    write(root, "app/src/main/kotlin/A.kt", "");
    let projects = Projects::discover(root);
    assert!(in_other_build(&projects, root, "app/nested/sub/src/main/kotlin/A.kt"));
    assert!(!in_other_build(&projects, root, "app/src/main/kotlin/A.kt"));
}

#[test]
fn a_nested_maven_build_is_another_build() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle.kts", "include(\"app\")");
    write(root, "app/build.gradle.kts", "");
    write(root, "app/vendor/pom.xml", "<project/>");
    write(root, "app/vendor/src/main/java/A.java", "");
    write(root, "app/src/main/java/A.java", "");
    let projects = Projects::discover(root);
    assert!(in_other_build(&projects, root, "app/vendor/src/main/java/A.java"));
    assert!(!in_other_build(&projects, root, "app/src/main/java/A.java"));
}

#[test]
fn a_directory_the_settings_file_does_not_include_is_another_build() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle.kts", "include(\"core\")");
    write(root, "core/build.gradle.kts", "");
    write(root, "extra/src/main/kotlin/A.kt", "");
    write(root, "core/src/main/kotlin/A.kt", "");
    let projects = Projects::discover(root);
    assert!(in_other_build(&projects, root, "extra/src/main/kotlin/A.kt"));
    assert!(!in_other_build(&projects, root, "core/src/main/kotlin/A.kt"));
}

#[test]
fn an_included_build_is_searched() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle.kts", "includeBuild(\"build-logic\")\ninclude(\"core\")");
    write(root, "core/build.gradle.kts", "");
    write(root, "build-logic/settings.gradle.kts", "");
    write(root, "build-logic/src/main/kotlin/B.kt", "");
    write(root, "build-logic/plugin/src/main/kotlin/P.kt", "");
    let projects = Projects::discover(root);
    assert!(!in_other_build(&projects, root, "build-logic/src/main/kotlin/B.kt"));
    // Not included by the build's own settings file, so not in its build.
    assert!(in_other_build(&projects, root, "build-logic/plugin/src/main/kotlin/P.kt"));
}

#[test]
fn build_src_is_searched() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle.kts", "include(\"core\")");
    write(root, "core/build.gradle.kts", "");
    write(root, "buildSrc/settings.gradle.kts", "");
    write(root, "buildSrc/src/main/kotlin/A.kt", "");
    write(root, "src/main/kotlin/A.kt", "");
    let projects = Projects::discover(root);
    assert!(!in_other_build(&projects, root, "buildSrc/src/main/kotlin/A.kt"));
    assert!(!in_other_build(&projects, root, "src/main/kotlin/A.kt"));
}

#[test]
fn a_file_where_no_build_is_known_is_searched() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "src/main/kotlin/A.kt", "");
    write(root, "extra/sub/A.kt", "");
    let projects = Projects::discover(root);
    assert!(!in_other_build(&projects, root, "extra/sub/A.kt"));
}

#[test]
fn a_non_literal_include_trusts_only_the_nested_build_test() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle.kts", "val names = listOf(\"core\")\ninclude(*names.toTypedArray())");
    write(root, "extra/src/main/kotlin/A.kt", "");
    write(root, "nested/settings.gradle", "");
    write(root, "nested/src/main/kotlin/A.kt", "");
    let projects = Projects::discover(root);
    assert!(!in_other_build(&projects, root, "extra/src/main/kotlin/A.kt"));
    assert!(in_other_build(&projects, root, "nested/src/main/kotlin/A.kt"));
}

#[test]
fn a_gradle_reported_module_makes_the_include_list_trusted() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle.kts", "val names = listOf(\"app\")\ninclude(*names.toTypedArray())");
    write(root, "app/build.gradle.kts", "");
    write(root, "app/src/main/kotlin/A.kt", "");
    write(root, "extra/src/main/kotlin/A.kt", "");
    let mut projects = Projects::discover(root);
    projects.apply_reported(&[ReportedModule {
        dir: root.join("app"),
        java: Vec::new(),
        kotlin: Vec::new(),
        java_level: None,
    }]);
    assert!(in_other_build(&projects, root, "extra/src/main/kotlin/A.kt"));
    assert!(!in_other_build(&projects, root, "app/src/main/kotlin/A.kt"));
}

#[test]
fn a_file_in_a_root_source_set_is_searched() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    write(root, "settings.gradle.kts", "include(\"core\")");
    write(root, "core/build.gradle.kts", "");
    write(root, "src/main/kotlin/a/A.kt", "");
    let projects = Projects::discover(root);
    assert!(!in_other_build(&projects, root, "src/main/kotlin/a/A.kt"));
}
