use super::*;

fn write(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

// ── detection ────────────────────────────────────────────────────────────────

fn launcher_name(tool: Option<BuildTool>) -> Option<String> {
    let launcher = match tool? {
        BuildTool::Gradle { launcher } | BuildTool::Maven { launcher } => launcher,
    };
    Some(launcher.file_name()?.to_string_lossy().into_owned())
}

#[test]
fn detects_gradle_and_prefers_its_wrapper() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "settings.gradle.kts", "");
    let detected = BuildTool::detect(dir.path());
    assert!(
        matches!(detected, Some(BuildTool::Gradle { .. })),
        "{detected:?}"
    );
    // Without a wrapper: an installed `gradle` (or the bare name, when none is found).
    assert!(
        launcher_name(detected).is_some_and(|name| name.starts_with("gradle")),
        "launcher must be gradle"
    );
    write(dir.path(), "gradlew", "#!/bin/sh\n");
    if !cfg!(windows) {
        assert_eq!(
            BuildTool::detect(dir.path()),
            Some(BuildTool::Gradle {
                launcher: dir.path().join("gradlew")
            })
        );
    }
}

#[test]
fn detects_maven_and_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(BuildTool::detect(dir.path()), None);
    write(dir.path(), "src/Main.kt", "fun main() {}");
    assert_eq!(BuildTool::detect(dir.path()), None);
    write(dir.path(), "pom.xml", "<project/>");
    let detected = BuildTool::detect(dir.path());
    assert!(
        matches!(detected, Some(BuildTool::Maven { .. })),
        "{detected:?}"
    );
    assert!(launcher_name(detected).is_some_and(|name| name.starts_with("mvn")));
}

#[cfg(unix)]
#[test]
fn installed_tool_is_found_outside_path_and_must_be_executable() {
    use std::os::unix::fs::PermissionsExt;
    let not_executable = tempfile::tempdir().unwrap();
    let installed = tempfile::tempdir().unwrap();
    write(not_executable.path(), "mvn", "#!/bin/sh\n");
    write(installed.path(), "mvn", "#!/bin/sh\n");
    std::fs::set_permissions(
        installed.path().join("mvn"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let directories = vec![
        PathBuf::from("/definitely/not/here"),
        not_executable.path().to_path_buf(),
        installed.path().to_path_buf(),
    ];
    assert_eq!(
        installed_tool("mvn", &directories),
        Some(installed.path().join("mvn"))
    );
    assert_eq!(installed_tool("gradle", &directories), None);
}

#[test]
fn search_dirs_cover_sdkman_and_package_managers() {
    let directories = search_dirs(&MAVEN_INSTALL);
    let has = |suffix: &str| {
        directories
            .iter()
            .any(|directory| directory.ends_with(suffix))
    };
    assert!(
        has(".sdkman/candidates/maven/current/bin"),
        "{directories:?}"
    );
    assert!(has("/opt/homebrew/bin") || cfg!(windows));
    assert!(has("/usr/share/maven/bin"));
}

#[test]
fn missing_launcher_is_reported_as_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let output = dir.path().join("out.txt");
    let failure = maven::resolve(dir.path(), Path::new("/definitely/not/here/mvn"), &output)
        .expect_err("a missing launcher can't succeed");
    assert!(
        matches!(&failure, BuildToolFailure::NotFound(program) if program.ends_with("mvn")),
        "{failure:?}"
    );
}

#[test]
fn sync_without_a_build_tool_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "src/Main.kt", "fun main() {}");
    assert_eq!(
        sync(dir.path(), false, SyncOptions::default()),
        SyncOutcome::NoBuildTool
    );
}

#[test]
fn sync_mode_parses_case_insensitively() {
    assert_eq!(SyncMode::parse("AUTO"), Some(SyncMode::Auto));
    assert_eq!(SyncMode::parse("off"), Some(SyncMode::Off));
    assert_eq!(SyncMode::parse("sometimes"), None);
}

// ── fingerprint ──────────────────────────────────────────────────────────────

#[test]
fn fingerprint_follows_build_files_only() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "settings.gradle.kts", "include(\":app\")\n");
    write(root, "app/build.gradle.kts", "dependencies {}\n");
    write(root, "app/src/main/kotlin/Main.kt", "fun main() {}\n");
    let original = build_fingerprint(root).unwrap();

    write(
        root,
        "app/src/main/kotlin/Main.kt",
        "fun main() { println() }\n",
    );
    write(
        root,
        "app/build/generated/build.gradle.kts",
        "ignored output\n",
    );
    assert_eq!(
        build_fingerprint(root).unwrap(),
        original,
        "sources and build output don't change the dependencies"
    );

    write(
        root,
        "gradle/libs.versions.toml",
        "[versions]\nkotlin = \"2.1.0\"\n",
    );
    let with_catalog = build_fingerprint(root).unwrap();
    assert_ne!(with_catalog, original, "a version catalog does");

    write(
        root,
        "app/build.gradle.kts",
        "dependencies { implementation(\"a:b:1\") }\n",
    );
    assert_ne!(
        build_fingerprint(root).unwrap(),
        with_catalog,
        "a build script does"
    );
}

#[test]
fn build_file_names_cover_gradle_maven_and_catalogs() {
    for name in [
        "build.gradle",
        "build.gradle.kts",
        "settings.gradle.kts",
        "gradle.properties",
        "gradle-wrapper.properties",
        "libs.versions.toml",
        "pom.xml",
    ] {
        assert!(is_build_file_name(name), "{name}");
    }
    for name in ["Main.kt", "build.xml", "versions.txt"] {
        assert!(!is_build_file_name(name), "{name}");
    }
}

// ── tool output ──────────────────────────────────────────────────────────────

#[test]
fn gradle_output_lines_become_dependencies() {
    let parsed = gradle::parse_output(concat!(
        "{\"coordinate\":\"com.acme:textkit:1.0.0\",\"jar\":\"/c/textkit-1.0.0.jar\",\"sources\":\"/c/textkit-1.0.0-sources.jar\"}\n",
        "{\"coordinate\":\"org.x:y:2\",\"jar\":\"/c/y-2.jar\",\"sources\":null}\n",
        "not json\n",
    ));
    assert!(!parsed.incomplete_sources);
    assert_eq!(
        parsed.dependencies,
        vec![
            ResolvedDependency {
                coordinate: "com.acme:textkit:1.0.0".to_owned(),
                jar: Some(PathBuf::from("/c/textkit-1.0.0.jar")),
                sources: Some(PathBuf::from("/c/textkit-1.0.0-sources.jar")),
                decompiled: None,
                test_only_in: Vec::new(),
            },
            ResolvedDependency {
                coordinate: "org.x:y:2".to_owned(),
                jar: Some(PathBuf::from("/c/y-2.jar")),
                sources: None,
                decompiled: None,
                test_only_in: Vec::new(),
            },
        ]
    );
}

#[test]
fn a_library_only_a_modules_tests_have_is_hidden_from_its_main_sources() {
    let parsed = gradle::parse_output(concat!(
        "{\"coordinate\":\"io.kotest:kotest:5\",\"jar\":\"/c/kotest-5.jar\",\"sources\":\"/c/kotest-5-sources.jar\",\"testOnlyIn\":[\"/w/lib\"]}\n",
        "{\"coordinate\":\"org.x:y:2\",\"jar\":\"/c/y-2.jar\",\"sources\":null}\n",
    ));
    assert_eq!(parsed.dependencies[0].test_only_in, [PathBuf::from("/w/lib")]);
    assert!(parsed.dependencies[1].test_only_in.is_empty());
    let manifest = DependencyManifest {
        format: MANIFEST_FORMAT,
        fingerprint: String::new(),
        build_tool: "gradle".to_owned(),
        dependencies: parsed.dependencies,
        incomplete_sources: false,
        saved_at: 0,
        modules: Vec::new(),
        sources_retries: 0,
        problems: Default::default(),
    };
    assert_eq!(
        manifest.test_only_jars(),
        std::collections::HashMap::from([(
            PathBuf::from("/w/lib"),
            std::collections::HashSet::from([PathBuf::from("/c/kotest-5-sources.jar")])
        )])
    );
}

#[test]
fn maven_output_pairs_jars_with_their_sources() {
    // Real `dependency:sources` + `dependency:list` output (both goals write
    // to the same file, with differently ordered fields).
    let parsed = maven::parse_output(concat!(
        "\n",
        "The following files have been resolved:\n",
        "   com.acme:textkit:jar:sources:1.0.0:/m2/com/acme/textkit/1.0.0/textkit-1.0.0-sources.jar -- module textkit (auto)\n",
        "\n",
        "The following files have NOT been resolved:\n",
        "   com.acme:textkit:jar:1.0.0:compile:/m2/com/acme/textkit/1.0.0/textkit-1.0.0.jar -- module textkit (auto)\n",
        "The following files have been resolved:\n",
        "   com.acme:textkit:jar:1.0.0:compile:/m2/com/acme/textkit/1.0.0/textkit-1.0.0.jar -- module textkit (auto)\n",
        "   org.jetbrains:annotations:jar:13.0:compile:/m2/org/jetbrains/annotations/13.0/annotations-13.0.jar\n",
        "   org.example:native:jar:linux:1.2:runtime:/m2/org/example/native/1.2/native-1.2-linux.jar\n",
    ));
    let textkit = parsed
        .iter()
        .find(|dependency| dependency.coordinate == "com.acme:textkit:1.0.0")
        .unwrap();
    assert_eq!(
        textkit.jar.as_deref(),
        Some(Path::new("/m2/com/acme/textkit/1.0.0/textkit-1.0.0.jar"))
    );
    assert_eq!(
        textkit.sources.as_deref(),
        Some(Path::new(
            "/m2/com/acme/textkit/1.0.0/textkit-1.0.0-sources.jar"
        ))
    );
    let annotations = parsed
        .iter()
        .find(|dependency| dependency.coordinate == "org.jetbrains:annotations:13.0")
        .unwrap();
    assert_eq!(annotations.sources, None);
    assert!(
        parsed
            .iter()
            .any(|dependency| dependency.coordinate == "org.example:native:1.2"),
        "a classifier jar keeps its real version: {parsed:?}"
    );
}

#[test]
fn maven_failure_in_one_module_keeps_the_other_modules_dependencies() {
    // gson's shape: `gson` resolves; `test-jpms` depends on the
    // never-installed `gson` SNAPSHOT and fails the whole run.
    let listed = maven::parse_output(concat!(
        "The following files have been resolved:\n",
        "   com.google.truth:truth:jar:1.4.5:test:/m2/com/google/truth/truth/1.4.5/truth-1.4.5.jar -- module truth (auto)\n",
        "   junit:junit:jar:4.13.2:test:/m2/junit/junit/4.13.2/junit-4.13.2.jar -- module junit [auto]\n",
    ));
    let failure =
        "[ERROR] Failed to execute goal on project test-jpms: Could not resolve dependencies";
    let resolved = maven::resolved_from(
        listed,
        maven::ModulesResolved::Some {
            failure: failure.to_owned(),
        },
        maven::Recovered::default(),
    )
    .expect("the modules that resolved still count");
    let coordinates: Vec<&str> = resolved
        .dependencies
        .iter()
        .map(|dependency| dependency.coordinate.as_str())
        .collect();
    assert_eq!(
        coordinates,
        ["com.google.truth:truth:1.4.5", "junit:junit:4.13.2"]
    );
    assert!(
        resolved.incomplete_sources,
        "a partial result is retried later"
    );

    assert_eq!(resolved.problems.reason.as_deref(), Some(failure));
    let nothing_listed = maven::resolved_from(
        Vec::new(),
        maven::ModulesResolved::Some {
            failure: failure.to_owned(),
        },
        maven::Recovered::default(),
    );
    match nothing_listed {
        Err(BuildToolFailure::Failed(message)) => assert_eq!(message, failure),
        other => panic!("a failed run that listed nothing is a failure: {other:?}"),
    }

    let complete = maven::resolved_from(
        Vec::new(),
        maven::ModulesResolved::All,
        maven::Recovered::default(),
    )
    .unwrap();
    assert!(!complete.incomplete_sources);
    assert!(complete.problems.is_empty());
}

#[test]
fn maven_output_accepts_windows_paths() {
    let parsed = maven::parse_output(
        "   com.acme:textkit:jar:1.0.0:compile:C:\\Users\\me\\.m2\\repository\\com\\acme\\textkit\\1.0.0\\textkit-1.0.0.jar\n",
    );
    assert_eq!(parsed.len(), 1, "{parsed:?}");
    assert_eq!(parsed[0].coordinate, "com.acme:textkit:1.0.0");
}

#[test]
fn gradle_marker_line_flags_incomplete_sources() {
    let parsed = gradle::parse_output(concat!(
        "{\"coordinate\":\"a:b:1\",\"jar\":\"/c/b-1.jar\",\"sources\":null}\n",
        "{\"incompleteSources\":true}\n",
    ));
    assert!(parsed.incomplete_sources);
    assert_eq!(parsed.dependencies.len(), 1);
}

#[test]
fn incomplete_manifest_is_retried_only_after_the_back_off() {
    let manifest = DependencyManifest {
        format: MANIFEST_FORMAT,
        fingerprint: "f".to_owned(),
        build_tool: "gradle".to_owned(),
        dependencies: vec![],
        incomplete_sources: true,
        saved_at: 1_000,
        modules: Vec::new(),
        sources_retries: 0,
        problems: Default::default(),
    };
    assert!(!manifest.is_due_for_retry(1_000 + 60));
    assert!(manifest.is_due_for_retry(1_000 + INCOMPLETE_RETRY_AFTER.as_secs()));
    let complete = DependencyManifest {
        incomplete_sources: false,
        ..manifest
    };
    assert!(!complete.is_due_for_retry(u64::MAX / 2));
}

#[test]
fn every_retry_that_fails_again_doubles_the_back_off() {
    let first = INCOMPLETE_RETRY_AFTER.as_secs();
    let manifest = |sources_retries| DependencyManifest {
        format: MANIFEST_FORMAT,
        fingerprint: "f".to_owned(),
        build_tool: "gradle".to_owned(),
        dependencies: vec![],
        incomplete_sources: true,
        saved_at: 1_000,
        modules: Vec::new(),
        sources_retries,
        problems: Default::default(),
    };
    assert!(manifest(0).is_due_for_retry(1_000 + first));
    assert!(!manifest(1).is_due_for_retry(1_000 + first));
    assert!(manifest(1).is_due_for_retry(1_000 + 2 * first));
    assert!(!manifest(3).is_due_for_retry(1_000 + 7 * first));
    // Never longer than a day, however many retries failed.
    assert!(manifest(u32::MAX).is_due_for_retry(1_000 + MAX_INCOMPLETE_RETRY_AFTER.as_secs()));
}

#[test]
fn login_shell_output_is_read_between_markers_only() {
    let output = format!(
        "Welcome to zsh!\n{SHELL_PATH_MARKER}/opt/zerobrew/bin:/usr/bin::/bin{SHELL_PATH_MARKER}/opt/zerobrew/opt/openjdk{SHELL_PATH_MARKER}\nbye"
    );
    let environment = parse_login_shell_output(&output);
    assert_eq!(
        environment.path,
        vec![
            PathBuf::from("/opt/zerobrew/bin"),
            PathBuf::from("/usr/bin"),
            PathBuf::from("/bin"),
        ]
    );
    assert_eq!(
        environment.java_home.as_deref(),
        Some("/opt/zerobrew/opt/openjdk")
    );

    let no_java_home = parse_login_shell_output(&format!(
        "{SHELL_PATH_MARKER}/usr/bin{SHELL_PATH_MARKER}{SHELL_PATH_MARKER}"
    ));
    assert_eq!(no_java_home.java_home, None);
    assert_eq!(
        parse_login_shell_output("no markers here"),
        LoginShellEnvironment::default()
    );
}

#[test]
fn failure_details_pick_the_error_lines() {
    let maven = "[INFO] Scanning for projects...\n\
        [ERROR] Failed to execute goal org.apache.maven.plugins:maven-dependency-plugin:3.8.1:sources: \
        Could not resolve dependencies: com.acme:missing:jar:9 was not found\n\
        [ERROR] \n\
        [ERROR] To see the full stack trace of the errors, re-run Maven with the -e switch.\n\
        [ERROR] -> [Help 1]\n";
    let details = failure_details(maven);
    assert!(
        details.starts_with("[ERROR] Failed to execute goal"),
        "{details}"
    );
    assert!(!details.contains("stack trace"), "{details}");

    let no_java = "Picked up JAVA_TOOL_OPTIONS: -Dx\nThe JAVA_HOME environment variable is not defined correctly,\n\
        this environment variable is needed to run this program.\n";
    assert!(failure_details(no_java).contains("JAVA_HOME"));
    assert!(!failure_details(no_java).contains("Picked up"));

    let plain = "line one\nline two\n";
    assert_eq!(failure_details(plain), "line one\nline two");
}

#[test]
fn zerobrew_prefix_is_a_known_location() {
    let directories = search_dirs(&MAVEN_INSTALL);
    assert!(
        directories
            .iter()
            .any(|directory| directory.ends_with("/opt/zerobrew/bin"))
    );
}

#[test]
fn gradle_decompiler_line_is_read() {
    let parsed = gradle::parse_output(concat!(
        "{\"coordinate\":\"a:b:1\",\"jar\":\"/c/b-1.jar\",\"sources\":null}\n",
        "{\"decompiler\":\"/c/vineflower-1.11.1.jar\"}\n",
    ));
    assert_eq!(
        parsed.decompiler.as_deref(),
        Some(Path::new("/c/vineflower-1.11.1.jar"))
    );
    assert_eq!(parsed.dependencies.len(), 1);
}

#[test]
fn gradle_resolves_the_decompiler_whenever_it_is_asked_for() {
    // javak asks for the decompiler when none is cached. A sources jar that
    // lacks some packages needs it as much as a missing sources jar does, so
    // the script must not wait for a dependency with no sources jar at all.
    let script = include_str!("javak-lsp-dependencies.gradle");
    assert!(script.contains("if (decompilerCoordinate != null) {"));
    assert!(!script.contains("anyWithoutSources"));
}

#[test]
fn gradle_hides_a_library_from_every_module_whose_compile_classpath_lacks_it() {
    // A library that no classpath of a module has (it is only in another
    // module) and one that only its runtime classpath has are not visible to
    // its main sources, as in the Kotlin LSP.
    let script = include_str!("javak-lsp-dependencies.gradle");
    assert!(script.contains("name == main.compileClasspathConfigurationName\n"));
    assert!(!script.contains("main.runtimeClasspathConfigurationName"));
    assert!(script.contains("testOnlyIn: allProjectDirs.findAll"));
    assert!(!script.contains("testIn"));
}

#[test]
fn gradle_module_lines_say_where_each_project_keeps_its_sources() {
    let parsed = gradle::parse_output(concat!(
        "{\"coordinate\":\"a:b:1\",\"jar\":\"/c/b-1.jar\",\"sources\":null}\n",
        "{\"module\":\":app\",\"dir\":\"/w/app\",\"java\":[\"/w/app/src/main/java\"],",
        "\"kotlin\":[\"/w/app/src/main/kotlin\"],\"javaLevel\":\"17\"}\n",
        "{\"module\":\":\",\"dir\":\"/w\",\"java\":[],\"kotlin\":[],\"javaLevel\":null}\n",
    ));
    assert_eq!(parsed.dependencies.len(), 1);
    assert_eq!(
        parsed.modules,
        [
            ReportedModule {
                dir: PathBuf::from("/w/app"),
                java: vec![PathBuf::from("/w/app/src/main/java")],
                kotlin: vec![PathBuf::from("/w/app/src/main/kotlin")],
                java_level: Some("17".to_owned()),
            },
            ReportedModule {
                dir: PathBuf::from("/w"),
                ..ReportedModule::default()
            },
        ]
    );
}

#[test]
fn decompile_option_is_part_of_the_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "pom.xml", "<project/>");
    let on = sync_fingerprint(
        dir.path(),
        SyncOptions {
            decompile: DecompileMode::OnDemand,
        },
    )
    .unwrap();
    let off = sync_fingerprint(
        dir.path(),
        SyncOptions {
            decompile: DecompileMode::Off,
        },
    )
    .unwrap();
    assert_ne!(on, off, "toggling decompileLibraries must re-sync");
}

#[test]
fn decompiled_sources_stand_in_for_missing_sources() {
    let dir = tempfile::tempdir().unwrap();
    let decompiled = dir.path().join("greeter-decompiled-sources.jar");
    std::fs::write(&decompiled, b"zip").unwrap();
    let manifest = DependencyManifest {
        format: MANIFEST_FORMAT,
        fingerprint: "f".to_owned(),
        build_tool: "maven".to_owned(),
        dependencies: vec![ResolvedDependency {
            coordinate: "com.acme:greeter:1.0.0".to_owned(),
            jar: None,
            sources: None,
            decompiled: Some(decompiled.clone()),
            test_only_in: Vec::new(),
        }],
        incomplete_sources: false,
        saved_at: 0,
        modules: Vec::new(),
        sources_retries: 0,
        problems: Default::default(),
    };
    assert_eq!(
        manifest.sources_jars_by_artifact(),
        vec![("com.acme".to_owned(), "greeter".to_owned(), decompiled)]
    );
}

#[test]
fn decompiled_files_are_packaged_as_a_sources_jar() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "out/com/acme/Greeter.java",
        "package com.acme;\nclass Greeter {}\n",
    );
    write(
        dir.path(),
        "out/com/acme/Util.kt",
        "package com.acme\nfun util() {}\n",
    );
    write(
        dir.path(),
        "out/META-INF/MANIFEST.MF",
        "Manifest-Version: 1.0\n",
    );
    let jar = dir.path().join("greeter-decompiled-sources.jar");
    decompile::package_sources(&dir.path().join("out"), &jar).unwrap();
    let mut archive = zip::ZipArchive::new(std::fs::File::open(&jar).unwrap()).unwrap();
    let mut names: Vec<String> = (0..archive.len())
        .map(|index| archive.by_index(index).unwrap().name().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec!["com/acme/Greeter.java", "com/acme/Util.kt"]);
}

/// `covers_whole_classpath` decides whether the shared Gradle cache is
/// crawled at all, so each arm it can take is pinned here.
fn manifest_of(build_tool: &str, jar: Option<PathBuf>) -> DependencyManifest {
    DependencyManifest {
        format: MANIFEST_FORMAT,
        fingerprint: "f".to_owned(),
        build_tool: build_tool.to_owned(),
        dependencies: vec![ResolvedDependency {
            coordinate: "com.acme:greeter:1.0.0".to_owned(),
            jar,
            sources: None,
            decompiled: None,
            test_only_in: Vec::new(),
        }],
        incomplete_sources: false,
        saved_at: 0,
        modules: Vec::new(),
        sources_retries: 0,
        problems: Default::default(),
    }
}

#[test]
fn a_maven_manifest_covers_the_whole_classpath() {
    let dir = tempfile::tempdir().unwrap();
    let jar = dir.path().join("greeter-1.0.0.jar");
    std::fs::write(&jar, b"jar").unwrap();

    assert!(
        manifest_of(BuildTool::MAVEN_NAME, Some(jar.clone())).covers_whole_classpath(),
        "`dependency:list` reports each module's fully-resolved classpath — \
         the shared Gradle cache can only add decoys on top of it"
    );
    assert!(
        !manifest_of(BuildTool::GRADLE_NAME, Some(jar)).covers_whole_classpath(),
        "a Gradle manifest misses buildSrc/plugin classpaths, which the \
         cache crawl covers"
    );
}

#[test]
fn a_manifest_whose_jars_are_gone_covers_nothing() {
    let manifest = manifest_of(
        BuildTool::MAVEN_NAME,
        Some(PathBuf::from("/nonexistent/greeter-1.0.0.jar")),
    );
    assert!(
        !manifest.covers_whole_classpath(),
        "replacing the cache crawl with a list of deleted jars would index \
         no libraries at all"
    );
    assert!(!manifest_of(BuildTool::MAVEN_NAME, None).covers_whole_classpath());
}

#[test]
fn maven_reactor_retry_runs_the_compile_phase_without_compiling() {
    use maven::SiblingModules;
    let output = Path::new("/tmp/deps.txt");

    let plain = maven::dependency_goal_arguments(output, SiblingModules::FromRepository);
    let reactor = maven::dependency_goal_arguments(output, SiblingModules::FromReactor);

    assert!(!plain.iter().any(|argument| argument == "compile"));
    // The phase must come before the dependency goals, so the reactor has
    // every sibling's output in place when they resolve.
    let compile = reactor.iter().position(|argument| argument == "compile");
    let list = reactor
        .iter()
        .position(|argument| argument.ends_with(":list"));
    assert!(compile.is_some() && compile < list, "{reactor:?}");
    assert!(
        reactor
            .iter()
            .any(|argument| argument == "-Dmaven.main.skip=true")
    );
    assert!(reactor.iter().any(|argument| argument == "--fail-at-end"));
}

#[test]
fn the_declared_java_version_is_read_from_the_root_build_file() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "pom.xml",
        "<project><properties><maven.compiler.release>17</maven.compiler.release>\
         </properties></project>",
    );
    assert_eq!(declared_java_version(dir.path()).as_deref(), Some("17"));

    let gradle = tempfile::tempdir().unwrap();
    write(
        gradle.path(),
        "build.gradle.kts",
        "java {\n  toolchain { languageVersion = JavaLanguageVersion.of(21) }\n}\n",
    );
    assert_eq!(declared_java_version(gradle.path()).as_deref(), Some("21"));

    let old = tempfile::tempdir().unwrap();
    // `1.8` is Java 8.
    write(old.path(), "build.gradle", "sourceCompatibility = 1.8\n");
    assert_eq!(declared_java_version(old.path()).as_deref(), Some("8"));

    // A key whose value is on the next line names no version.
    let empty = tempfile::tempdir().unwrap();
    write(
        empty.path(),
        "build.gradle",
        "sourceCompatibility =\n\n17\n",
    );
    assert_eq!(declared_java_version(empty.path()), None);
}

#[test]
fn maven_compiler_plugin_executions_name_the_level_too() {
    // jsoup declares nothing in `<properties>`: the levels are inside the
    // compiler plugin's executions, and the highest one is the project's.
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "pom.xml",
        "<project><properties><project.build.sourceEncoding>UTF-8\
         </project.build.sourceEncoding></properties><build><plugins><plugin>\
         <artifactId>maven-compiler-plugin</artifactId><executions>\
         <execution><configuration><source>8</source><target>8</target>\
         </configuration></execution>\
         <execution><configuration><release>8</release></configuration></execution>\
         <execution><configuration><release>11</release></configuration></execution>\
         <execution><configuration><source>1.8</source></configuration></execution>\
         </executions></plugin><plugin><configuration><sources><source>\
         ${project.basedir}/src/test/java11</source></sources></configuration>\
         </plugin></plugins></build></project>",
    );
    assert_eq!(declared_java_version(dir.path()).as_deref(), Some("11"));
}

fn zip_of(path: &Path, entries: &[&str]) {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    for entry in entries {
        zip.start_file(*entry, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"x").unwrap();
    }
    zip.finish().unwrap();
}

#[test]
fn the_packages_a_sources_jar_lacks_are_missing() {
    let dir = tempfile::tempdir().unwrap();
    let jar = dir.path().join("assertj.jar");
    let sources = dir.path().join("assertj-sources.jar");
    zip_of(
        &jar,
        &[
            "META-INF/MANIFEST.MF",
            "META-INF/versions/9/module-info.class",
            "org/assertj/core/api/Assertions.class",
            "org/assertj/core/api/Assertions$1.class",
            "org/assertj/core/internal/bytebuddy/ByteBuddy.class",
            "org/assertj/core/internal/bytebuddy/ByteBuddy$Inner.class",
            "org/assertj/core/util/package-info.class",
        ],
    );
    zip_of(&sources, &["org/assertj/core/api/Assertions.java"]);
    assert_eq!(
        decompile::missing_packages(&jar, &sources).unwrap(),
        vec!["org/assertj/core/internal/bytebuddy".to_owned()]
    );
    let dependency = ResolvedDependency {
        coordinate: "org.assertj:assertj-core:3.22.0".to_owned(),
        jar: Some(jar.clone()),
        sources: Some(sources.clone()),
        decompiled: None,
        test_only_in: Vec::new(),
    };
    assert_eq!(
        decompile::missing_sources(&dependency),
        Some(decompile::Missing::Packages(vec![
            "org/assertj/core/internal/bytebuddy".to_owned()
        ]))
    );
    // A Kotlin file's `FooKt` class is in the package of `Foo.kt`.
    zip_of(&jar, &["demo/UtilKt.class"]);
    zip_of(&sources, &["demo/Util.kt"]);
    assert_eq!(
        decompile::missing_sources(&ResolvedDependency {
            jar: Some(jar),
            sources: Some(sources),
            ..dependency.clone()
        }),
        None
    );
    assert_eq!(
        decompile::missing_sources(&ResolvedDependency {
            sources: None,
            ..dependency
        }),
        Some(decompile::Missing::Everything)
    );
}

#[test]
fn a_jar_with_sources_and_its_decompiled_rest_gives_both() {
    let dir = tempfile::tempdir().unwrap();
    let sources = dir.path().join("assertj-sources.jar");
    let rest = dir.path().join("assertj-missing-sources.jar");
    std::fs::write(&sources, b"zip").unwrap();
    std::fs::write(&rest, b"zip").unwrap();
    let manifest = DependencyManifest {
        dependencies: vec![ResolvedDependency {
            coordinate: "org.assertj:assertj-core:3.22.0".to_owned(),
            jar: None,
            sources: Some(sources.clone()),
            decompiled: Some(rest.clone()),
            test_only_in: Vec::new(),
        }],
        ..manifest_of("maven", None)
    };
    let jars: Vec<PathBuf> = manifest
        .sources_jars_by_artifact()
        .into_iter()
        .map(|(_, _, jar)| jar)
        .collect();
    assert_eq!(jars, vec![sources, rest]);
}

#[test]
fn a_kotlin_sources_jar_laid_out_by_source_set_lacks_no_package() {
    use std::io::Write;
    let dir = tempfile::tempdir().unwrap();
    let jar = dir.path().join("kotlinx-coroutines-core-jvm.jar");
    let sources = dir.path().join("kotlinx-coroutines-core-jvm-sources.jar");
    zip_of(
        &jar,
        &[
            "kotlinx/coroutines/Job.class",
            "kotlinx/coroutines/flow/Flow.class",
            "kotlinx/coroutines/flow/FlowKt.class",
            "kotlinx/coroutines/internal/shaded/Hidden.class",
            "kotlinx/coroutines/unsigned/UJobKt.class",
        ],
    );
    let mut zip = zip::ZipWriter::new(std::fs::File::create(&sources).unwrap());
    for (entry, text) in [
        (
            "commonMain/Job.kt",
            "/* licence */\n@file:JvmName(\"JobKt\")\npackage kotlinx.coroutines\n\ninterface Job\n",
        ),
        (
            "commonMain/flow/Flow.kt",
            "package kotlinx.coroutines.flow\n\ninterface Flow<T>\n",
        ),
        (
            "jvmMain/UJob.kt",
            "@file:kotlin.jvm.JvmPackageName(\"kotlinx.coroutines.unsigned\")\npackage kotlinx.coroutines\n",
        ),
    ] {
        zip.start_file(entry, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(text.as_bytes()).unwrap();
    }
    zip.finish().unwrap();
    // Only the package no file declares is missing, not every package.
    assert_eq!(
        decompile::missing_packages(&jar, &sources).unwrap(),
        vec!["kotlinx/coroutines/internal/shaded".to_owned()]
    );
}

#[test]
fn the_decompile_setting_takes_a_mode_or_a_bool() {
    use serde_json::json;
    assert_eq!(DecompileMode::default(), DecompileMode::OnDemand);
    assert_eq!(
        DecompileMode::parse(&json!("onDemand")),
        Some(DecompileMode::OnDemand)
    );
    assert_eq!(
        DecompileMode::parse(&json!("EAGER")),
        Some(DecompileMode::Eager)
    );
    assert_eq!(
        DecompileMode::parse(&json!("off")),
        Some(DecompileMode::Off)
    );
    assert_eq!(
        DecompileMode::parse(&json!(true)),
        Some(DecompileMode::OnDemand)
    );
    assert_eq!(
        DecompileMode::parse(&json!(false)),
        Some(DecompileMode::Off)
    );
    assert_eq!(DecompileMode::parse(&json!("sometimes")), None);
}

#[test]
fn switching_between_the_modes_that_decompile_needs_no_new_sync() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("pom.xml"), "<project/>").unwrap();
    let fingerprint = |decompile| sync_fingerprint(dir.path(), SyncOptions { decompile }).unwrap();
    assert_eq!(
        fingerprint(DecompileMode::OnDemand),
        fingerprint(DecompileMode::Eager)
    );
    assert_ne!(
        fingerprint(DecompileMode::OnDemand),
        fingerprint(DecompileMode::Off)
    );
}

#[test]
fn the_build_runs_in_the_one_folder_that_holds_it() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "web/package.json", "{}");
    write(dir.path(), "backend/pom.xml", "<project/>");
    assert_eq!(build_root(dir.path()), dir.path().join("backend"));

    // Two projects: none is the one; a build at the root wins.
    write(dir.path(), "other/pom.xml", "<project/>");
    assert_eq!(build_root(dir.path()), dir.path());
    write(dir.path(), "pom.xml", "<project/>");
    assert_eq!(build_root(dir.path()), dir.path());
}

// ── older build tools ────────────────────────────────────────────────────────

/// A fake `mvn` that refuses the 3.8.1 plugin like Maven 3.6.0 does, and
/// with the older plugin writes the `-DoutputFile` the way plugin 3.1.2 does.
#[cfg(unix)]
#[test]
fn maven_too_old_for_the_plugin_retries_with_the_older_one() {
    let dir = tempfile::tempdir().unwrap();
    let calls = dir.path().join("calls.txt");
    write(
        dir.path(),
        "mvn",
        &format!(
            r#"echo "$@" >> {calls}
case "$*" in
  *dependency-plugin:3.8.1*)
    echo "[ERROR] Failed to execute goal ...:3.8.1:sources (default-cli) on project demo: The plugin org.apache.maven.plugins:maven-dependency-plugin:3.8.1 requires Maven version 3.6.3 -> [Help 1]"
    exit 1;;
esac
for argument in "$@"; do case "$argument" in -DoutputFile=*) out="${{argument#-DoutputFile=}}";; esac; done
printf '\nThe following files have been resolved:\n   junit:junit:jar:sources:4.13.2:/r/junit/4.13.2/junit-4.13.2-sources.jar -- module junit (auto)\n   junit:junit:jar:4.13.2:compile:/r/junit/4.13.2/junit-4.13.2.jar -- module junit [auto]\n' >> "$out"
"#,
            calls = calls.display()
        ),
    );
    let output = dir.path().join("out.txt");
    let resolved = maven::resolve(dir.path(), &dir.path().join("mvn"), &output).unwrap();
    assert_eq!(resolved.dependencies.len(), 1);
    assert!(resolved.dependencies[0].jar.is_some() && resolved.dependencies[0].sources.is_some());
    let calls = std::fs::read_to_string(calls).unwrap();
    assert_eq!(calls.matches("3.8.1:sources").count(), 1, "{calls}");
    assert!(
        calls.contains("maven-dependency-plugin:3.1.2:sources"),
        "{calls}"
    );
    assert!(
        calls.contains("maven-dependency-plugin:3.1.2:list"),
        "{calls}"
    );
}

#[cfg(unix)]
#[test]
fn maven_too_old_for_every_plugin_says_which_maven_and_what_to_do() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "mvn",
        r#"if [ "$1" = "-v" ]; then echo "Apache Maven 2.2.1 (r801777; 2009-08-06)"; exit 0; fi
echo "[ERROR] The plugin org.apache.maven.plugins:maven-dependency-plugin:3.1.2 requires Maven version 3.0 -> [Help 1]"
exit 1
"#,
    );
    let output = dir.path().join("out.txt");
    let failure = maven::resolve(dir.path(), &dir.path().join("mvn"), &output)
        .map(|_| ())
        .expect_err("nothing resolved");
    let message = failure.message();
    assert!(message.contains("Maven 2.2.1 is too old"), "{message}");
    assert!(message.contains("at least Maven 3.0"), "{message}");
    assert!(message.contains("Upgrade Maven"), "{message}");
    assert!(
        !message.contains("[ERROR]") && !message.contains("[Help"),
        "{message}"
    );
}

#[test]
fn maven_unreachable_repository_is_one_short_message() {
    let output = concat!(
        "[ERROR] Failed to execute goal on project demo: Could not collect dependencies for project demo:demo:jar:1.0\n",
        "[ERROR] Failed to read artifact descriptor for qa.unreachable:ghost:jar:1.0\n",
        "[ERROR] \tCaused by: The following artifacts could not be resolved: qa.unreachable:ghost:pom:1.0 (absent): ",
        "Could not transfer artifact qa.unreachable:ghost:pom:1.0 from/to qa-unreachable (http://127.0.0.1:9/repo): ",
        "Connect to 127.0.0.1:9 [/127.0.0.1] failed: Connection refused (connect failed)\n",
        "[ERROR] -> [Help 1]\n[ERROR] [Help 1] http://cwiki.apache.org/confluence/display/MAVEN/DependencyResolutionException\n",
    );
    let message = maven::explain_failure(Path::new("mvn"), output);
    assert!(
        message.contains("127.0.0.1:9") && message.contains("Connection refused"),
        "{message}"
    );
    assert!(
        message.len() <= 600 && message.lines().count() <= 4,
        "{message}"
    );
    assert!(
        !message.contains("[ERROR]") && !message.contains("[Help"),
        "{message}"
    );
    // Other failures: Maven's first lines, without its markup.
    let other = maven::explain_failure(
        Path::new("mvn"),
        "[ERROR] Some other problem -> [Help 1]\n[ERROR] [Help 1] http://x\n",
    );
    assert_eq!(other, "Maven failed: Some other problem");
}

#[test]
fn gradle_without_the_configuration_cache_option_is_recognised() {
    // Gradle 4.10.3 to 6.5 answer the option javak-lsp passes with their usage text.
    let usage = "\nUnknown command-line option '--no-configuration-cache'.\n\nUSAGE: gradle [option...] [task...]\n";
    assert!(gradle::option_unknown(usage));
    assert!(!gradle::option_unknown(
        "FAILURE: Build failed with an exception."
    ));
}

#[test]
fn gradle_on_a_java_it_does_not_support_names_the_versions_and_the_fix() {
    assert!(gradle::java_unsupported(
        "> BUG! exception in phase 'semantic analysis' in source unit '_BuildScript_' Unsupported class file major version 65"
    ));
    assert!(gradle::java_unsupported(
        "   > Could not initialize class org.codehaus.groovy.vmplugin.v7.Java7"
    ));
    assert!(!gradle::java_unsupported(
        "Could not resolve junit:junit:4.13.2"
    ));
    let message = gradle::java_unsupported_message(Some("7.6.6"), Some(21));
    assert!(
        message.contains("Gradle 7.6.6 does not support Java 21"),
        "{message}"
    );
    assert!(message.contains("at least 8.5"), "{message}");
    assert!(
        message.contains("upgrade Gradle") && message.contains("JAVA_HOME"),
        "{message}"
    );
    // A Java older than the Gradle needs: only a newer Java helps.
    let old_java = gradle::java_unsupported_message(Some("9.1.0"), Some(8));
    assert!(!old_java.contains("upgrade"), "{old_java}");
    assert_eq!(gradle::java_major("21.0.13.1"), Some(21));
    assert_eq!(gradle::java_major("1.8.0_392"), Some(8));
    assert_eq!(gradle::minimum_gradle_for_java(25), Some("9.1"));
    assert_eq!(gradle::minimum_gradle_for_java(99), None);
}

#[cfg(unix)]
#[test]
fn maven_2_failing_with_only_build_error_is_reported_as_too_old() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        "mvn",
        "if [ \"$1\" = \"-v\" ]; then echo \"Apache Maven 2.2.1 (r801777; 2009-08-06)\"; exit 0; fi\necho \"[ERROR] BUILD ERROR\"\nexit 1\n",
    );
    let message = maven::explain_failure(&dir.path().join("mvn"), "[ERROR] BUILD ERROR\n");
    assert_eq!(
        message,
        "Maven 2.2.1 is too old: javak-lsp's dependency sync requires at least Maven 3.0. Upgrade Maven (for a wrapper, raise distributionUrl in .mvn/wrapper/maven-wrapper.properties)."
    );
}

// ── a dependency that can't be resolved ──────────────────────────────────────

/// `group/as/dirs/artifact/version/<file>` under `repository`, created empty.
fn repository_file(repository: &Path, group: &str, artifact: &str, version: &str, file: &str) {
    let relative = format!("{}/{artifact}/{version}/{file}", group.replace('.', "/"));
    write(repository, &relative, "");
}

const TREE: &str = concat!(
    "com.example:app:jar:1.0\n",
    "+- org.apache.commons:commons-lang3:jar:3.14.0:compile\n",
    "+- com.example:core:jar:1.0:compile\n",
    "|  \\- com.google.guava:guava:jar:33.0-jre:compile (optional)\n",
    "+- org.example:native:jar:linux-x86_64:1.2:runtime\n",
    "+- org.example:fixtures:test-jar:2.0:test\n",
    "+- org.example:bom:pom:3.0:import\n",
    "\\- does.not:exist:jar:9.9:compile\n",
    "com.example:core:jar:1.0\n",
    "\\- junit:junit:jar:4.13.2:test\n",
);

#[test]
fn maven_tree_lines_become_artifacts() {
    let artifacts = maven::parse_tree(TREE);
    let coordinates: Vec<String> = artifacts
        .iter()
        .map(|artifact| format!("{artifact:?}"))
        .collect();
    assert_eq!(artifacts.len(), 10, "{coordinates:#?}");
    assert_eq!(
        maven::parse_tree("[INFO] Scanning for projects...\n\n"),
        Vec::new()
    );
}

#[test]
fn maven_failed_module_takes_what_the_local_repository_holds() {
    let dir = tempfile::tempdir().unwrap();
    let repository = dir.path();
    repository_file(repository, "org.apache.commons", "commons-lang3", "3.14.0", "commons-lang3-3.14.0.jar");
    repository_file(repository, "com.google.guava", "guava", "33.0-jre", "guava-33.0-jre.jar");
    repository_file(repository, "com.google.guava", "guava", "33.0-jre", "guava-33.0-jre-sources.jar");
    repository_file(repository, "org.example", "native", "1.2", "native-1.2-linux-x86_64.jar");
    repository_file(repository, "org.example", "fixtures", "2.0", "fixtures-2.0-tests.jar");
    // junit came from a module whose `list` worked.
    let listed = vec![ResolvedDependency {
        coordinate: "junit:junit:4.13.2".to_owned(),
        jar: Some(PathBuf::from("/listed/junit-4.13.2.jar")),
        sources: None,
        decompiled: None,
        test_only_in: Vec::new(),
    }];
    let recovered = maven::recover_from_local_repository(TREE, repository, &listed);
    let found: Vec<(&str, bool)> = recovered
        .dependencies
        .iter()
        .map(|dependency| {
            assert!(dependency.jar.as_ref().is_some_and(|jar| jar.is_file()));
            (dependency.coordinate.as_str(), dependency.sources.is_some())
        })
        .collect();
    assert_eq!(
        found,
        [
            ("org.apache.commons:commons-lang3:3.14.0", false),
            ("com.google.guava:guava:33.0-jre", true),
            ("org.example:native:1.2", false),
            ("org.example:fixtures:2.0", false),
        ]
    );
    // The build's own module `core` is source, the `pom` holds no classes,
    // junit was listed already: only the missing jar is unresolved.
    assert_eq!(recovered.unresolved, ["does.not:exist:9.9"]);

    let resolved = maven::resolved_from(
        listed,
        maven::ModulesResolved::Some {
            failure: "Maven failed: Could not find artifact does.not:exist:jar:9.9".to_owned(),
        },
        recovered,
    )
    .expect("what resolved is kept");
    assert_eq!(resolved.dependencies.len(), 5);
    assert!(resolved.incomplete_sources);
    assert_eq!(resolved.problems.unresolved, ["does.not:exist:9.9"]);
}

/// A fake `mvn`: the dependency goals fail the only module (as Maven does
/// for one missing artifact, after downloading the others) and write
/// nothing; the recovery run writes the tree and the local repository.
#[cfg(unix)]
#[test]
fn maven_one_missing_dependency_keeps_the_others() {
    let dir = tempfile::tempdir().unwrap();
    let repository = dir.path().join("m2");
    repository_file(&repository, "org.apache.commons", "commons-lang3", "3.14.0", "commons-lang3-3.14.0.jar");
    repository_file(&repository, "org.apache.commons", "commons-lang3", "3.14.0", "commons-lang3-3.14.0-sources.jar");
    let calls = dir.path().join("calls.txt");
    write(
        dir.path(),
        "mvn",
        &format!(
            r#"echo "$@" >> {calls}
case "$*" in
  *dependency-plugin:3.8.1:tree*)
    for argument in "$@"; do case "$argument" in
      -DoutputFile=*) tree="${{argument#-DoutputFile=}}";;
      -Doutput=*) repository="${{argument#-Doutput=}}";;
    esac; done
    printf '{repository}' > "$repository"
    printf 't:t:jar:1\n+- org.apache.commons:commons-lang3:jar:3.14.0:compile\n\\- does.not:exist:jar:9.9:compile\n' >> "$tree"
    exit 0;;
esac
echo "[ERROR] Failed to execute goal on project t: Could not resolve dependencies for project t:t:jar:1: Could not find artifact does.not:exist:jar:9.9 in central (https://repo.maven.apache.org/maven2) -> [Help 1]"
exit 1
"#,
            calls = calls.display(),
            repository = repository.display()
        ),
    );
    std::fs::set_permissions(
        dir.path().join("mvn"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let output = dir.path().join("out.txt");
    let resolved = maven::resolve(dir.path(), &dir.path().join("mvn"), &output)
        .expect("one missing dependency must not fail the others");
    assert_eq!(resolved.dependencies.len(), 1, "{resolved:?}");
    let lang = &resolved.dependencies[0];
    assert_eq!(lang.coordinate, "org.apache.commons:commons-lang3:3.14.0");
    assert!(lang.jar.is_some() && lang.sources.is_some());
    assert_eq!(resolved.problems.unresolved, ["does.not:exist:9.9"]);
    let message = resolved.problems.message("maven").unwrap();
    assert!(
        message.starts_with(
            "javak-lsp: Maven could not resolve 1 dependency: does.not:exist:9.9. \
             The other libraries are indexed."
        ),
        "{message}"
    );
    let calls = std::fs::read_to_string(calls).unwrap();
    assert!(
        calls.contains("maven-help-plugin:3.5.1:evaluate -Dexpression=settings.localRepository"),
        "{calls}"
    );
    assert!(!output.with_extension("tree").exists());
    assert!(!output.with_extension("repository").exists());
}

#[test]
fn gradle_unresolved_lines_are_problems_not_dependencies() {
    let parsed = gradle::parse_output(concat!(
        "{\"coordinate\":\"org.apache.commons:commons-text:1.12.0\",\"jar\":\"/c/text.jar\",\"sources\":null}\n",
        "{\"unresolved\":\"org.apache.commons:commons-lang3:314.0\",\"reason\":\"Could not find org.apache.commons:commons-lang3:314.0.\"}\n",
        "{\"unresolved\":\"does.not:exist:9.9\",\"reason\":\"Could not find does.not:exist:9.9.\"}\n",
        "{\"module\":\":\",\"dir\":\"/p\",\"java\":[],\"kotlin\":[]}\n",
    ));
    assert_eq!(parsed.dependencies.len(), 1);
    assert_eq!(parsed.modules.len(), 1);
    assert_eq!(
        parsed.problems.unresolved,
        ["org.apache.commons:commons-lang3:314.0", "does.not:exist:9.9"]
    );
    assert_eq!(
        parsed.problems.message("gradle").as_deref(),
        Some(
            "javak-lsp: Gradle could not resolve 2 dependencies: \
             org.apache.commons:commons-lang3:314.0, does.not:exist:9.9. \
             The other libraries are indexed.\n\
             Could not find org.apache.commons:commons-lang3:314.0."
        )
    );
}

#[test]
fn problems_message_names_a_few_and_counts_the_rest() {
    let mut problems = SyncProblems::default();
    assert_eq!(problems.message("maven"), None);
    for index in 0..8 {
        problems.add(format!("g:a{index}:1"), None);
    }
    problems.add("g:a0:1".to_owned(), None);
    assert_eq!(
        problems.message("maven").as_deref(),
        Some(
            "javak-lsp: Maven could not resolve 8 dependencies: \
             g:a0:1, g:a1:1, g:a2:1, g:a3:1, g:a4:1 and 3 more. The other libraries are indexed."
        )
    );
    let only_reason = SyncProblems {
        unresolved: Vec::new(),
        reason: Some("Maven failed: boom".to_owned()),
    };
    assert_eq!(
        only_reason.message("maven").as_deref(),
        Some(
            "javak-lsp: Maven could not resolve the dependencies of some modules; \
             the libraries it resolved are indexed.\nMaven failed: boom"
        )
    );
}

/// A fake `gradlew` that resolves one library and not another: the sync
/// succeeds, says so once, says it again on a later start, and a retry
/// that finds the same problem doesn't repeat it.
#[cfg(unix)]
#[test]
fn sync_with_an_unresolved_dependency_indexes_the_rest_and_says_so_once() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "settings.gradle", "");
    write(root, "build.gradle", "");
    write(
        root,
        "gradlew",
        r#"for argument in "$@"; do case "$argument" in -DjavakLsp.output=*) out="${argument#-DjavakLsp.output=}";; esac; done
printf '{"coordinate":"g:found:1","jar":"/c/found-1.jar","sources":null}\n{"unresolved":"g:missing:1","reason":"Could not find g:missing:1."}\n' > "$out"
"#,
    );
    std::fs::set_permissions(
        root.join("gradlew"),
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    let options = SyncOptions::default();
    let problems = |outcome: SyncOutcome| match outcome {
        SyncOutcome::Synced {
            dependencies,
            problems,
            ..
        } => {
            assert_eq!(dependencies, 1);
            problems
        }
        SyncOutcome::UpToDate { problems } => problems,
        other => panic!("the sync must succeed: {other:?}"),
    };
    let first = problems(sync(root, false, options));
    assert!(
        first
            .as_deref()
            .is_some_and(|message| message.contains("g:missing:1")),
        "{first:?}"
    );
    let manifest = load_manifest(root).unwrap();
    assert!(manifest.incomplete_sources, "an unresolved one is retried");
    assert_eq!(manifest.problems.unresolved, ["g:missing:1"]);

    // A new start of the server: the manifest is current, still told.
    assert!(matches!(
        sync(root, false, options),
        SyncOutcome::UpToDate { problems: Some(_) }
    ));

    // The retry is due and finds the same problem: not told again.
    let mut due = manifest;
    due.saved_at = 0;
    save_manifest(root, &due).unwrap();
    assert_eq!(problems(sync(root, false, options)), None);
    // Asked for: told again.
    assert!(problems(sync(root, true, options)).is_some());

    let _ = std::fs::remove_file(manifest_path(root));
}
