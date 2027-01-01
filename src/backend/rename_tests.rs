use std::path::Path;

use super::*;
use tower_lsp::LspService;
use crate::language::Language;

/// `A.kt` declares `rename` and calls it; it is open at version 3.
/// `B.kt` calls it too. It is on disk only: the client does not have it open.
const KOTLIN_A: &str = "fun rename() {}\n\nfun run() {\n    rename()\n}\n";
const KOTLIN_B: &str = "fun other() {\n    rename()\n}\n";

/// `Main.java` declares `rename` and calls it, as an open file.
const JAVA: &str = "class Main {\n    void rename() {}\n    void run() {\n        rename();\n    }\n}\n";

fn uri(directory: &Path, name: &str) -> Url {
    Url::from_file_path(directory.join(name)).unwrap()
}

/// The server with `A.kt` and `Main.java` open, and `B.kt` on disk in
/// `directory`. `by_document` is the client's documentChanges support.
fn server(directory: &Path, by_document: bool) -> LspService<Backend> {
    std::fs::write(directory.join("B.kt"), KOTLIN_B).unwrap();
    let indexer = Indexer::new();
    indexer.open(uri(directory, "A.kt"), KOTLIN_A.to_owned(), Language::Kotlin);
    indexer.set_version(&uri(directory, "A.kt"), 3);
    indexer.open(uri(directory, "Main.java"), JAVA.to_owned(), Language::Java);
    indexer.set_version(&uri(directory, "Main.java"), 7);
    indexer.reread(&uri(directory, "B.kt"));
    let (service, _socket) = LspService::new(|client| backend_over(Arc::new(indexer), client));
    service
        .inner()
        .edits_by_document
        .store(by_document, Ordering::Relaxed);
    service
}

/// Renames the declaration at `line`, `column` in `name` to `renamed`.
async fn rename(
    service: &LspService<Backend>,
    directory: &Path,
    name: &str,
    line: u32,
    column: u32,
) -> WorkspaceEdit {
    let params = RenameParams {
        text_document_position: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: uri(directory, name),
            },
            position: tower_lsp::lsp_types::Position::new(line, column),
        },
        new_name: "renamed".to_owned(),
        work_done_progress_params: Default::default(),
    };
    service
        .inner()
        .rename(params)
        .await
        .unwrap()
        .expect("a rename answer")
}

/// The versions of the document edits, by file name, in the order sent.
fn versions(edit: &WorkspaceEdit) -> Vec<(String, Option<i32>)> {
    let Some(DocumentChanges::Operations(operations)) = &edit.document_changes else {
        panic!("no documentChanges operations: {edit:?}");
    };
    operations
        .iter()
        .filter_map(|operation| match operation {
            DocumentChangeOperation::Edit(edit) => Some((
                edit.text_document.uri.path().rsplit('/').next().unwrap().to_owned(),
                edit.text_document.version,
            )),
            DocumentChangeOperation::Op(_) => None,
        })
        .collect()
}

#[tokio::test]
async fn a_kotlin_rename_is_answered_with_document_changes_and_versions() {
    let directory = tempfile::tempdir().unwrap();
    let service = server(directory.path(), true);
    let edit = rename(&service, directory.path(), "A.kt", 0, 5).await;
    assert!(edit.changes.is_none());
    // Sorted by uri: A.kt before B.kt. A.kt is open at version 3, B.kt is not open.
    assert_eq!(
        versions(&edit),
        vec![("A.kt".to_owned(), Some(3)), ("B.kt".to_owned(), None)]
    );
}

#[tokio::test]
async fn a_kotlin_rename_without_document_changes_support_is_answered_with_changes() {
    let directory = tempfile::tempdir().unwrap();
    let service = server(directory.path(), false);
    let edit = rename(&service, directory.path(), "A.kt", 0, 5).await;
    assert!(edit.document_changes.is_none());
    let changes = edit.changes.expect("changes");
    assert!(changes.contains_key(&uri(directory.path(), "A.kt")));
}

#[tokio::test]
async fn a_java_rename_keeps_null_versions_and_empty_changes() {
    let directory = tempfile::tempdir().unwrap();
    let service = server(directory.path(), true);
    let edit = rename(&service, directory.path(), "Main.java", 1, 9).await;
    // Main.java is open at version 7, but jdtls sends no version for it.
    assert_eq!(versions(&edit), vec![("Main.java".to_owned(), None)]);
    assert_eq!(edit.changes, Some(HashMap::new()));
}

/// The edits of `A.kt` by the renames of the Kotlin server, sent as `changes`.
async fn kotlin_changes(directory: &Path, by_document: bool) -> HashMap<Url, Vec<TextEdit>> {
    let service = server(directory, by_document);
    rename(&service, directory, "A.kt", 0, 5)
        .await
        .changes
        .expect("changes")
}

#[tokio::test]
async fn a_kotlin_rename_sends_only_the_tail_of_the_new_name() {
    let directory = tempfile::tempdir().unwrap();
    let changes = kotlin_changes(directory.path(), false).await;
    // `rename` -> `renamed`: the declaration, the call in A.kt and the call in B.kt.
    let edits: Vec<&TextEdit> = changes.values().flatten().collect();
    assert_eq!(edits.len(), 3);
    for edit in edits {
        assert_eq!(edit.range.start, edit.range.end);
        assert_eq!(edit.new_text, "d");
    }
    let a = &changes[&uri(directory.path(), "A.kt")];
    assert_eq!(a[0].range.start, tower_lsp::lsp_types::Position::new(0, 10));
}

#[tokio::test]
async fn a_java_rename_still_replaces_the_whole_name() {
    let directory = tempfile::tempdir().unwrap();
    let service = server(directory.path(), false);
    let edit = rename(&service, directory.path(), "Main.java", 1, 9).await;
    // jdtls merges the edits of a file: the whole name `rename` is replaced, not its tail.
    let changes = edit.changes.expect("changes");
    let java = &changes[&uri(directory.path(), "Main.java")];
    assert_eq!(java.len(), 1);
    assert_eq!(java[0].range.start, tower_lsp::lsp_types::Position::new(1, 9));
    assert!(java[0].new_text.starts_with("renamed() {}"));
}

#[test]
fn a_kept_prefix_is_left_out_of_the_edit() {
    assert_eq!(kept_chars(true, "rename", "renamed"), (6, 0));
}

#[test]
fn a_kept_suffix_is_left_out_of_the_edit() {
    assert_eq!(kept_chars(true, "named", "renamed"), (0, 5));
    assert_eq!(kept_chars(true, "amed", "renamed"), (0, 4));
}

#[test]
fn a_kept_prefix_and_suffix_are_both_left_out() {
    assert_eq!(kept_chars(true, "xAy", "xBBy"), (1, 1));
}

#[test]
fn a_name_with_no_common_part_is_replaced_whole() {
    assert_eq!(kept_chars(true, "total", "renamed"), (0, 0));
}

#[test]
fn a_prefix_and_suffix_never_overlap() {
    assert_eq!(kept_chars(true, "aa", "aaa"), (2, 0));
    assert_eq!(kept_chars(true, "aaa", "aa"), (2, 0));
}

#[test]
fn equal_names_and_other_languages_keep_the_whole_name() {
    assert_eq!(kept_chars(true, "renamed", "renamed"), (0, 0));
    assert_eq!(kept_chars(false, "rename", "renamed"), (0, 0));
}

/// The server with each `(name, text)` open, and the Java `java/lang/Object`
/// the class of `Any.toString()` is looked up in.
fn server_with(directory: &Path, files: &[(&str, &str)]) -> LspService<Backend> {
    let indexer = Indexer::new();
    let object = "package java.lang;\npublic class Object {\n    public String toString() { return null; }\n}\n";
    indexer.open(uri(directory, "java/lang/Object.java"), object.to_owned(), Language::Java);
    for (name, text) in files {
        let language = if name.ends_with(".java") { Language::Java } else { Language::Kotlin };
        indexer.open(uri(directory, name), (*text).to_owned(), language);
    }
    let (service, _socket) = LspService::new(|client| backend_over(Arc::new(indexer), client));
    service.inner().edits_by_document.store(true, Ordering::Relaxed);
    service
}

/// Renames the declaration at `line`, `column` in `name` to `new_name`.
async fn rename_as(
    service: &LspService<Backend>,
    directory: &Path,
    name: &str,
    (line, column): (u32, u32),
    new_name: &str,
) -> WorkspaceEdit {
    let params = RenameParams {
        text_document_position: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: uri(directory, name) },
            position: tower_lsp::lsp_types::Position::new(line, column),
        },
        new_name: new_name.to_owned(),
        work_done_progress_params: Default::default(),
    };
    service.inner().rename(params).await.unwrap().expect("a rename answer")
}

/// The edits of each file by name, as the `changes` of the answer.
fn edits_by_name(edit: &WorkspaceEdit) -> HashMap<String, Vec<TextEdit>> {
    let Some(DocumentChanges::Operations(operations)) = &edit.document_changes else {
        panic!("no documentChanges operations: {edit:?}");
    };
    operations
        .iter()
        .filter_map(|operation| match operation {
            DocumentChangeOperation::Edit(text) => {
                let name = text.text_document.uri.path().rsplit('/').next().unwrap().to_owned();
                let edits = text
                    .edits
                    .iter()
                    .map(|edit| match edit {
                        OneOf::Left(edit) => edit.clone(),
                        OneOf::Right(annotated) => annotated.text_edit.clone(),
                    })
                    .collect();
                Some((name, edits))
            }
            DocumentChangeOperation::Op(_) => None,
        })
        .collect()
}

#[tokio::test]
async fn a_kotlin_override_of_any_tostring_renames_alone() {
    let directory = tempfile::tempdir().unwrap();
    let service = server_with(
        directory.path(),
        &[
            ("A.kt", "class A {\n    override fun toString(): String = \"a\"\n}\n"),
            ("B.kt", "class B {\n    override fun toString(): String = \"b\"\n}\n"),
        ],
    );
    let edit = rename_as(&service, directory.path(), "A.kt", (1, 17), "toStringRenamed").await;
    let edits = edits_by_name(&edit);
    assert!(!edits.contains_key("B.kt"), "sibling renamed: {edits:?}");
    let a = &edits["A.kt"];
    assert_eq!(a.len(), 2, "{a:?}");
    // The `override ` modifier is deleted: chars 4 to 13 of line 1.
    assert_eq!(a[0].range.start, tower_lsp::lsp_types::Position::new(1, 4));
    assert_eq!(a[0].range.end, tower_lsp::lsp_types::Position::new(1, 13));
    assert_eq!(a[0].new_text, "");
    // The name gets the chars it does not share with the old name at its end.
    assert_eq!(a[1].range.start, tower_lsp::lsp_types::Position::new(1, 25));
    assert_eq!(a[1].new_text, "Renamed");
}

#[tokio::test]
async fn a_kotlin_override_of_tostring_does_not_rename_siblings_of_a_shared_base() {
    let directory = tempfile::tempdir().unwrap();
    let service = server_with(
        directory.path(),
        &[
            ("Base.kt", "open class Base\n"),
            ("A.kt", "class A : Base() {\n    override fun toString(): String = \"a\"\n}\n"),
            ("B.kt", "class B : Base() {\n    override fun toString(): String = \"b\"\n}\n"),
        ],
    );
    let edit = rename_as(&service, directory.path(), "A.kt", (1, 17), "toStringRenamed").await;
    let edits = edits_by_name(&edit);
    assert!(!edits.contains_key("B.kt"), "sibling renamed: {edits:?}");
    assert_eq!(edits["A.kt"].len(), 2);
    assert_eq!(edits["A.kt"][0].new_text, "");
}

#[tokio::test]
async fn a_kotlin_override_of_a_workspace_member_keeps_its_override_and_renames_the_interface() {
    let directory = tempfile::tempdir().unwrap();
    let service = server_with(
        directory.path(),
        &[
            ("Shape.kt", "interface Shape {\n    fun area(): Int\n}\n"),
            ("Sq.kt", "class Sq : Shape {\n    override fun area() = 1\n}\n"),
        ],
    );
    let edit = rename_as(&service, directory.path(), "Sq.kt", (1, 17), "renamed").await;
    let edits = edits_by_name(&edit);
    // The interface's declaration is renamed with the override.
    assert!(edits["Shape.kt"].iter().any(|edit| edit.new_text == "renamed"));
    // Sq.kt keeps `override`: no edit starts at its line start.
    assert!(edits["Sq.kt"].iter().all(|edit| edit.range.start.character >= 17));
}

#[tokio::test]
async fn a_kotlin_override_of_tostring_renames_alone_past_a_workspace_interface_that_overrides_any() {
    // Issue 228, case 1: `KoBaseDeclaration` declares `override fun toString()`
    // (an override of `Any`), and `KoTypeArgumentDeclarationCore` overrides it
    // through a sub-interface. The Kotlin LSP renames only the class's method.
    let directory = tempfile::tempdir().unwrap();
    let service = server_with(
        directory.path(),
        &[
            ("Base.kt", "interface Base {\n\n    override fun toString(): String\n}\n"),
            ("Sub.kt", "interface Sub : Base\n"),
            ("C.kt", "class C : Sub {\n    override fun toString(): String = \"c\"\n}\n"),
            ("Use.kt", "fun use(sub: Sub) = sub.toString()\n"),
        ],
    );
    let edit = rename_as(&service, directory.path(), "C.kt", (1, 17), "toStringRenamed").await;
    let edits = edits_by_name(&edit);
    assert!(!edits.contains_key("Base.kt"), "interface member renamed: {edits:?}");
    assert!(!edits.contains_key("Use.kt"), "call through the interface renamed: {edits:?}");
    let c = &edits["C.kt"];
    assert_eq!(c.len(), 2, "{c:?}");
    assert_eq!(c[0].range.start, tower_lsp::lsp_types::Position::new(1, 4));
    assert_eq!(c[0].range.end, tower_lsp::lsp_types::Position::new(1, 13));
    assert_eq!(c[0].new_text, "");
    assert_eq!(c[1].range.start, tower_lsp::lsp_types::Position::new(1, 25));
    assert_eq!(c[1].new_text, "Renamed");
}
