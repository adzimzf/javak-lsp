use super::*;

/// The indent size of `file` below a directory that holds `configs`.
fn size_of(configs: &[(&str, &str)], file: &str) -> usize {
    let directory = tempfile::tempdir().unwrap();
    for (path, text) in configs {
        let path = directory.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    indent_size(&directory.path().join(file))
}

/// The size a root `.editorconfig` with `text` gives `src/main/A.kt`.
fn size(text: &str) -> usize {
    let text = format!("root = true\n{text}");
    size_of(&[(".editorconfig", &text)], "src/main/A.kt")
}

#[test]
fn indent_size_follows_the_specification() {
    assert_eq!(size(""), 4);
    assert_eq!(size("[*]\nindent_size = 2"), 2);
    assert_eq!(size("[*]\nIndent_Size=2"), 2);
    assert_eq!(size("[*]\nindent_style = space"), 4);
    assert_eq!(size("[*]\ntab_width = 2"), 4);
    assert_eq!(size("[*]\nindent_style = tab"), 4);
    assert_eq!(size("[*]\nindent_style = tab\ntab_width = 2"), 2);
    assert_eq!(size("[*]\nindent_style = tab\nindent_size = 2"), 2);
    assert_eq!(size("[*]\nindent_size = tab\ntab_width = 3"), 3);
    assert_eq!(size("[*]\nindent_size = 0"), 4);
    assert_eq!(size("[*]\nindent_size = 1000"), 32);
    assert_eq!(size("[*]\nindent_size = 2\n[*.kt]\nindent_size = unset"), 4);
    assert_eq!(size("# [*]\n; indent_size = 2\nindent_size = 2"), 4);
}

#[test]
fn a_section_applies_to_the_files_its_glob_names() {
    for glob in [
        "*",
        "*.kt",
        "*.{kt,kts}",
        "{*.java,*.kt}",
        "A.kt",
        "?.kt",
        "[AB].kt",
        "[!B].kt",
        "[A-C].kt",
        "src/**.kt",
        "src/**/A.kt",
        "/src/main/*.kt",
        "**/main/A.kt",
        "**.kt",
    ] {
        assert_eq!(size(&format!("[{glob}]\nindent_size = 2")), 2, "{glob}");
    }
    for glob in [
        "*.java",
        "*.class",
        "[!A].kt",
        "src/*.kt",
        "main/A.kt",
        "*.{kt}",
        "{1..3}.kt",
    ] {
        assert_eq!(size(&format!("[{glob}]\nindent_size = 2")), 4, "{glob}");
    }
    let numbered = [(".editorconfig", "[v{1..3}.kt]\nindent_size = 2")];
    assert_eq!(size_of(&numbered, "v2.kt"), 2);
    assert_eq!(size_of(&numbered, "v4.kt"), 4);
}

/// The longest line of `file` below a directory that holds `configs`.
fn columns_of(configs: &[(&str, &str)], file: &str) -> usize {
    let directory = tempfile::tempdir().unwrap();
    for (path, text) in configs {
        let path = directory.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    max_line_length(&directory.path().join(file))
}

/// The longest line `src/main/A.kt` gets below a root `.editorconfig` with
/// `text`.
fn columns(text: &str) -> usize {
    let text = format!("root = true\n{text}");
    columns_of(&[(".editorconfig", &text)], "src/main/A.kt")
}

#[test]
fn max_line_length_follows_the_specification() {
    assert_eq!(columns(""), 120);
    assert_eq!(columns("[*]\nmax_line_length = 140"), 140);
    assert_eq!(columns("[*]\nMax_Line_Length=140"), 140);
    assert_eq!(columns("[*]\nmax_line_length = off"), usize::MAX);
    assert_eq!(columns("[*]\nmax_line_length = wide"), 120);
    assert_eq!(columns("[*]\nmax_line_length = 0"), 120);
    assert_eq!(columns("[*]\nmax_line_length = -5"), 120);
    assert_eq!(
        columns("[*]\nmax_line_length = 140\n[*.kt]\nmax_line_length = unset"),
        120
    );
}

#[test]
fn max_line_length_nearer_root_without_a_limit_gives_the_default() {
    let outer = (".editorconfig", "[*]\nmax_line_length = 140");
    let root = ("a/.editorconfig", "root = true");
    assert_eq!(columns_of(&[outer, root], "a/b/A.kt"), 120);
    assert_eq!(columns_of(&[outer], "a/b/A.kt"), 140);
}

#[test]
fn the_nearer_file_wins_and_root_ends_the_search() {
    let outer = (".editorconfig", "[*]\nindent_size = 8");
    let near = ("a/b/.editorconfig", "[*]\nindent_size = 2");
    assert_eq!(size_of(&[outer, near], "a/b/A.kt"), 2);
    assert_eq!(size_of(&[outer, near], "a/A.kt"), 8);
    let root = ("a/.editorconfig", "root = true");
    assert_eq!(size_of(&[outer, root], "a/b/A.kt"), 4);
}
