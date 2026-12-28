use std::collections::HashMap;
use std::path::PathBuf;

use tower_lsp::LspService;

use super::*;
use crate::dependency_sync::stubs::tests::compiled;
use crate::indexer::library::tests::jar_named;
use crate::language::Language;

const SOURCE: &str = "package p;\n\n// Not the layout of a view.\npublic class Box {\n    public Box() {}\n    public int size(java.util.List<String> items) { return 0; }\n    public int size(String... items) { return 0; }\n    public static class Lid {\n        public int size;\n    }\n    public record Tag(String name) {\n        public String name() { return name; }\n    }\n}\n";

const JAVA: &str = "import p.Box;\n\nclass Main {\n    void run(Box box, Box.Lid lid) {\n        box.size(\"a\");\n        int n = lid.size;\n    }\n}\n";

const KOTLIN: &str = "import p.Box\n\nfun run(box: Box, lid: Box.Lid, tag: Box.Tag) {\n    box.size(\"a\")\n    lid.size\n    tag.name()\n}\n";

/// The server over `SOURCE` mounted as a library, with or without a class
/// view for it, and the two files open; `None` where there is no `javac`.
fn server(with_view: bool) -> Option<(tempfile::TempDir, LspService<Backend>)> {
    let directory = tempfile::tempdir().unwrap();
    let binary = compiled(
        directory.path(),
        &[("p/Box.java", SOURCE)],
        &["--release", "17"],
    )?;
    let sources = jar_named(
        directory.path(),
        "lib-sources.jar",
        &[("p/Box.java", SOURCE)],
    );
    let mut indexer = Indexer::new();
    indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("sources")));
    indexer.libraries.replace(std::slice::from_ref(&sources));
    let views: HashMap<PathBuf, PathBuf> =
        with_view.then_some((sources, binary)).into_iter().collect();
    indexer.libraries.set_class_views(views);
    indexer.open(uri("Main.java"), JAVA.to_owned(), Language::Java);
    indexer.open(uri("Main.kt"), KOTLIN.to_owned(), Language::Kotlin);
    let (service, _socket) = LspService::new(|client| backend_over(Arc::new(indexer), client));
    Some((directory, service))
}

fn uri(name: &str) -> Url {
    Url::parse(&format!("file:///work/{name}")).unwrap()
}

/// The file text and place answered for the definition at `needle`'s last
/// character in `name`.
async fn definition(service: &LspService<Backend>, name: &str, needle: &str) -> (String, u32, u32) {
    let text = if name == "Main.kt" { KOTLIN } else { JAVA };
    let at = text.find(needle).unwrap() + needle.len() - 1;
    let line = text[..at].matches('\n').count() as u32;
    let column = (at - text[..at].rfind('\n').map_or(0, |newline| newline + 1)) as u32;
    let params = GotoDefinitionParams {
        text_document_position_params: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: uri(name) },
            position: tower_lsp::lsp_types::Position::new(line, column),
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    let answer = service.inner().goto_definition(params).await.unwrap();
    let Some(GotoDefinitionResponse::Array(places)) = answer else {
        panic!("no definition of {needle}");
    };
    let start = places[0].range.start;
    let text = std::fs::read_to_string(places[0].uri.to_file_path().unwrap()).unwrap();
    (text, start.line, start.character)
}

/// The text from the place on.
fn there((text, line, column): &(String, u32, u32)) -> &str {
    &text.lines().nth(*line as usize).unwrap()[*column as usize..]
}

#[tokio::test]
async fn a_kotlin_file_is_answered_with_the_class_view() {
    let Some((_directory, service)) = server(true) else {
        return;
    };
    for (needle, declared) in [
        ("box.size", "size(java.lang.String... p1)"),
        ("lid.size", "size;"),
        ("tag.name", "name()"),
        ("Box.Lid", "Lid {"),
        ("import p.Box", "Box {"),
    ] {
        let found = definition(&service, "Main.kt", needle).await;
        assert!(found.0.contains("IntelliJ API Decompiler"), "{needle}");
        assert!(there(&found).starts_with(declared), "{}", there(&found));
    }
}

#[tokio::test]
async fn a_java_file_is_answered_with_the_source() {
    let Some((_directory, service)) = server(true) else {
        return;
    };
    let found = definition(&service, "Main.java", "box.size").await;
    assert_eq!(found.0, SOURCE);
    assert!(there(&found).starts_with("size(String... items)"));
}

#[tokio::test]
async fn a_jar_with_no_class_view_is_answered_with_the_source() {
    let Some((_directory, service)) = server(false) else {
        return;
    };
    let found = definition(&service, "Main.kt", "box.size").await;
    assert_eq!(found.0, SOURCE);
    assert!(there(&found).starts_with("size(String... items)"));
}

#[tokio::test]
async fn an_opened_class_view_is_not_indexed() {
    let Some((_directory, service)) = server(true) else {
        return;
    };
    let text = definition(&service, "Main.kt", "box.size").await.0;
    let params = GotoDefinitionParams {
        text_document_position_params: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: uri("Main.kt"),
            },
            position: tower_lsp::lsp_types::Position::new(3, 8),
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    let backend = service.inner();
    let Some(GotoDefinitionResponse::Array(places)) =
        backend.goto_definition(params).await.unwrap()
    else {
        panic!("no view");
    };
    let view = places[0].uri.clone();
    backend
        .did_open(DidOpenTextDocumentParams {
            text_document: TextDocumentItem::new(view.clone(), "java".to_owned(), 1, text.clone()),
        })
        .await;
    backend
        .did_change(DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier::new(view.clone(), 2),
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text,
            }],
        })
        .await;
    backend
        .did_save(DidSaveTextDocumentParams {
            text_document: TextDocumentIdentifier { uri: view.clone() },
            text: None,
        })
        .await;
    assert_eq!(backend.indexer.text(&view), None);
    assert_eq!(backend.indexer.open_uris().len(), 2);
    let snapshot = backend.indexer.snapshot();
    assert!(snapshot.file(&view).is_none());
}

const LOMBOK_ENUM: &str = "package example;\n\nimport lombok.AllArgsConstructor;\nimport lombok.Getter;\n\n@AllArgsConstructor\n@Getter\npublic enum EntityType {\n    MARKET(0);\n\n    private final Integer dbValue;\n}\n";

const LOMBOK_USER: &str = "package example;\n\nimport java.util.Objects;\n\nclass Example {\n    Integer typeCode;\n\n    boolean matches(EntityType type) {\n        return Objects.equals(typeCode, type.getDbValue());\n    }\n}\n";

/// The server over a source jar with a Lombok enum and the file that calls
/// its getter. The jar beside it holds the compiled class, as in a Maven
/// repository; the Lombok jar is not on the classpath (scope `provided`).
async fn lombok_enum_definition() -> (String, u32, u32) {
    let directory = tempfile::tempdir().unwrap();
    jar_named(
        directory.path(),
        "lib-1.0.jar",
        &[("example/EntityType.class", "x")],
    );
    let sources = jar_named(
        directory.path(),
        "lib-1.0-sources.jar",
        &[("example/EntityType.java", LOMBOK_ENUM)],
    );
    let mut indexer = Indexer::new();
    indexer.libraries = Arc::new(Libraries::extracting_into(directory.path().join("sources")));
    indexer.libraries.replace(std::slice::from_ref(&sources));
    let user = uri("Example.java");
    indexer.open(user.clone(), LOMBOK_USER.to_owned(), Language::Java);
    let (service, _socket) = LspService::new(|client| backend_over(Arc::new(indexer), client));
    let at = LOMBOK_USER.find("getDbValue").unwrap() + 3;
    let line = LOMBOK_USER[..at].matches('\n').count() as u32;
    let column = (at - LOMBOK_USER[..at].rfind('\n').unwrap() - 1) as u32;
    let params = GotoDefinitionParams {
        text_document_position_params: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: user },
            position: tower_lsp::lsp_types::Position::new(line, column),
        },
        work_done_progress_params: Default::default(),
        partial_result_params: Default::default(),
    };
    let answer = service.inner().goto_definition(params).await.unwrap();
    let Some(GotoDefinitionResponse::Array(places)) = answer else {
        panic!("no definition of getDbValue");
    };
    let start = places[0].range.start;
    let text = std::fs::read_to_string(places[0].uri.to_file_path().unwrap()).unwrap();
    (text, start.line, start.character)
}

#[tokio::test]
async fn a_lombok_getter_of_an_enum_in_a_library_is_found_at_its_field() {
    let found = lombok_enum_definition().await;
    assert_eq!(found.0, LOMBOK_ENUM);
    assert!(
        there(&found).starts_with("dbValue;"),
        "{}",
        there(&found)
    );
}
