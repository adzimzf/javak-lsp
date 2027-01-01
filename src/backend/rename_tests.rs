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
