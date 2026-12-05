use super::*;
use tower_lsp::lsp_types::{
    CompletionTextEdit, InsertReplaceEdit, MarkupContent, MarkupKind, Position,
};

fn range(start: u32, end: u32) -> Range {
    Range {
        start: Position {
            line: 3,
            character: start,
        },
        end: Position {
            line: 3,
            character: end,
        },
    }
}

fn item(label: &str, text: &str, insert: Range, replace: Range) -> CompletionItem {
    CompletionItem {
        label: label.to_owned(),
        text_edit: Some(CompletionTextEdit::InsertAndReplace(InsertReplaceEdit {
            new_text: text.to_owned(),
            insert,
            replace,
        })),
        documentation: Some(Documentation::MarkupContent(MarkupContent {
            kind: MarkupKind::Markdown,
            value: format!("about {label}"),
        })),
        ..CompletionItem::default()
    }
}

#[test]
fn an_edit_over_the_default_range_is_said_as_its_text() {
    let lists = Lists::default();
    let mut items = vec![item("private", "private ", range(4, 5), range(4, 5))];
    lists.defer(&mut items, &[false], range(4, 5), range(4, 5));
    let result = serde_json::to_value(tower_lsp::lsp_types::CompletionList {
        is_incomplete: false,
        items,
    })
    .unwrap();
    let rid = list_id(&result).expect("the list is numbered");
    let shaped = shape(
        result,
        lists.defaults(rid).expect("the latest list has defaults"),
    );
    let item = &shaped["items"][0];
    assert_eq!(item["textEditText"], "private ");
    assert!(item.get("textEdit").is_none());
    assert!(
        item.get("documentation").is_none(),
        "documentation waits for resolve"
    );
    assert_eq!(item["command"]["command"], ON_DID_SELECT);
    assert_eq!(
        shaped["itemDefaults"]["editRange"]["insert"],
        serde_json::to_value(range(4, 5)).unwrap()
    );
    assert_eq!(shaped["itemDefaults"]["insertTextFormat"], 2);
}

#[test]
fn an_edit_over_another_range_stays_an_edit() {
    let lists = Lists::default();
    let mut items = vec![item("List", "java.util.List", range(0, 5), range(0, 5))];
    lists.defer(&mut items, &[false], range(4, 5), range(4, 5));
    let result = serde_json::to_value(tower_lsp::lsp_types::CompletionList {
        is_incomplete: false,
        items,
    })
    .unwrap();
    let rid = list_id(&result).unwrap();
    let shaped = shape(result, lists.defaults(rid).unwrap());
    assert_eq!(shaped["items"][0]["textEdit"]["newText"], "java.util.List");
    assert!(shaped["items"][0].get("textEditText").is_none());
}

#[test]
fn a_plain_text_is_escaped_since_the_defaults_read_it_as_a_snippet() {
    let lists = Lists::default();
    let mut plain = item("Outer$Inner", "Outer$Inner", range(4, 5), range(4, 5));
    plain.insert_text_format = Some(tower_lsp::lsp_types::InsertTextFormat::PLAIN_TEXT);
    let mut items = vec![plain];
    lists.defer(&mut items, &[false], range(4, 5), range(4, 5));
    let result = serde_json::to_value(tower_lsp::lsp_types::CompletionList {
        is_incomplete: false,
        items,
    })
    .unwrap();
    let rid = list_id(&result).unwrap();
    let shaped = shape(result, lists.defaults(rid).unwrap());
    assert_eq!(shaped["items"][0]["textEditText"], "Outer\\$Inner");
    assert!(shaped["items"][0].get("insertTextFormat").is_none());
}

#[test]
fn resolve_gives_back_what_was_deferred_of_the_latest_list_only() {
    let lists = Lists::default();
    let mut first = vec![item("Paint", "Paint", range(4, 5), range(4, 5))];
    lists.defer(&mut first, &[false], range(4, 5), range(4, 5));
    let resolved = lists.resolve(first[0].clone());
    assert!(resolved.documentation.is_some());

    let mut second = vec![item("Panel", "Panel", range(4, 5), range(4, 5))];
    lists.defer(&mut second, &[false], range(4, 5), range(4, 5));
    let stale = lists.resolve(first[0].clone());
    assert!(
        stale.documentation.is_none(),
        "an older list's item resolves to itself"
    );
}

#[test]
fn documentation_said_eagerly_stays_in_the_list() {
    let lists = Lists::default();
    let mut items = vec![item(
        "class",
        "class ${1:Name} {}",
        range(4, 5),
        range(4, 5),
    )];
    lists.defer(&mut items, &[true], range(4, 5), range(4, 5));
    assert!(items[0].documentation.is_some());
}

#[test]
fn resolve_gives_back_the_edit_the_client_cannot_send() {
    let lists = Lists::default();
    let mut plain = item("Outer$Inner", "Outer$Inner();", range(4, 5), range(4, 6));
    plain.insert_text_format = Some(tower_lsp::lsp_types::InsertTextFormat::PLAIN_TEXT);
    let mut items = vec![plain];
    lists.defer(&mut items, &[false], range(4, 5), range(4, 6));
    // What the client sends back: the shaped item, its `textEditText` lost.
    let mut sent = items[0].clone();
    sent.text_edit = None;
    sent.insert_text_format = None;
    let resolved = lists.resolve(sent);
    let Some(CompletionTextEdit::InsertAndReplace(edit)) = resolved.text_edit else {
        panic!("resolve gives the edit back");
    };
    assert_eq!(edit.new_text, "Outer\\$Inner();");
    assert_eq!(edit.insert, range(4, 5));
    assert_eq!(edit.replace, range(4, 6));
    assert_eq!(resolved.insert_text_format, Some(InsertTextFormat::SNIPPET));
}
