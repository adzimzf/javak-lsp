use super::*;

#[test]
fn a_name_that_runs_on_comes_before_its_prefix() {
    use std::cmp::Ordering::{Equal, Greater, Less};
    assert_eq!(jdt_name_order("ProcessBuilder", "Process"), Less);
    assert_eq!(jdt_name_order("Process", "ProcessBuilder"), Greater);
    assert_eq!(jdt_name_order("Package", "Process"), Less);
    assert_eq!(jdt_name_order("Paint", "Paint"), Equal);
}

#[test]
fn the_sort_text_is_jdtls_s() {
    // A keyword spelled as typed, a type of `java.lang`, one to import.
    assert_eq!(
        jdt_sort_text(jdt_sort_value(
            49,
            Some(ItemKind::Keyword),
            OfferKind::Keyword
        )),
        "999999213"
    );
    assert_eq!(
        jdt_sort_text(jdt_sort_value(44, Some(ItemKind::Class), OfferKind::Type)),
        "999999292"
    );
    assert_eq!(
        jdt_sort_text(jdt_sort_value(41, Some(ItemKind::Class), OfferKind::Type)),
        "999999340"
    );
    assert_eq!(jdt_sort_text(0), "999999999");
}

fn offer(name: &str, qualified: Option<&str>, kind: OfferKind, relevance: Option<i32>) -> Offer {
    Offer {
        name: name.to_owned(),
        kind,
        qualified: qualified.map(str::to_owned),
        relevance,
        ..Offer::default()
    }
}

#[test]
fn ranked_offers_are_ordered_by_relevance_then_qualified_name_templates_last() {
    let template = Offer {
        shown: Shown {
            kind: Some(ItemKind::Snippet),
            ..Shown::default()
        },
        ..offer("psvm", None, OfferKind::Keyword, None)
    };
    let offers = vec![
        template,
        offer("Paint", Some("java.awt.Paint"), OfferKind::Type, Some(41)),
        offer(
            "Process",
            Some("java.lang.Process"),
            OfferKind::Type,
            Some(44),
        ),
        offer(
            "PaintContext",
            Some("java.awt.PaintContext"),
            OfferKind::Type,
            Some(41),
        ),
        offer("public", None, OfferKind::Keyword, Some(49)),
        offer(
            "ProcessBuilder",
            Some("java.lang.ProcessBuilder"),
            OfferKind::Type,
            Some(44),
        ),
    ];
    let (proposals, incomplete) = proposals(offers, "p");
    let order: Vec<(&str, &str)> = proposals
        .iter()
        .map(|proposal| (proposal.name.as_str(), proposal.sort.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            ("public", "999999213"),
            ("ProcessBuilder", "999999292"),
            ("Process", "999999292"),
            ("PaintContext", "999999340"),
            ("Paint", "999999340"),
            ("psvm", "999999999"),
        ]
    );
    assert!(!incomplete);
}

#[test]
fn an_offer_without_relevance_keeps_the_server_s_own_order() {
    let offers = vec![
        offer("value", None, OfferKind::Local, None),
        offer("Paint", Some("java.awt.Paint"), OfferKind::Type, Some(41)),
    ];
    let (proposals, _) = proposals(offers, "");
    let sorts: Vec<&str> = proposals
        .iter()
        .map(|proposal| proposal.sort.as_str())
        .collect();
    assert_eq!(sorts, ["0000", "0001"]);
}

/// `Element.html(String)` is not an override of `Node.html(T)`, `T` being
/// the method's own variable (an `Appendable` once erased): both are
/// offered, and the override of `html(T)` once.
#[test]
fn an_overload_is_not_an_override_of_a_method_with_a_type_variable_of_its_own() {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let mut indexer = Indexer::new();
    let files = [
        (
            "file:///work/p/Node.java",
            "package p;\npublic abstract class Node {\n  public <T extends Appendable> T html(T appendable) { return appendable; }\n}\n",
        ),
        (
            "file:///work/p/Element.java",
            "package p;\npublic class Element extends Node {\n  public String html() { return \"\"; }\n  public Element html(String html) { return this; }\n  @Override public <T extends Appendable> T html(T appendable) { return appendable; }\n}\n",
        ),
        (
            "file:///work/p/Use.java",
            "package p;\nclass Use {\n  void m(Element e) {\n    e.h\n  }\n}\n",
        ),
    ];
    for (uri, text) in files {
        indexer.open(Url::parse(uri).unwrap(), text.to_owned(), Language::Java);
    }
    let snapshot = indexer.snapshot();
    let file = snapshot
        .file(&Url::parse("file:///work/p/Use.java").unwrap())
        .unwrap();
    let offers = offers(&snapshot, file, Position { line: 3, column: 7 }, None);
    let html = offers.iter().find(|offer| offer.name == "html").expect("html is offered");
    assert_eq!(html.declarations.len(), 3);
}

/// A static method of an interface is not a member of what implements it.
#[test]
fn a_static_method_of_an_interface_is_not_inherited() {
    use crate::indexer::Indexer;
    use tower_lsp::lsp_types::Url;
    let names = |statement: &str| -> Vec<String> {
        let mut indexer = Indexer::new();
        let files = [
            (
                "file:///work/p/Seq.java",
                "package p;\npublic interface Seq {\n  static int compare(Seq a, Seq b) { return 0; }\n  default int length() { return 0; }\n}\n".to_owned(),
            ),
            (
                "file:///work/p/Text.java",
                "package p;\npublic class Text implements Seq {\n  public static Text of() { return null; }\n}\n".to_owned(),
            ),
            (
                "file:///work/p/Use.java",
                format!("package p;\nclass Use {{\n  void m(Text t) {{\n    {statement}\n  }}\n}}\n"),
            ),
        ];
        let column = 4 + statement.len() as u32;
        for (uri, text) in files {
            indexer.open(Url::parse(uri).unwrap(), text, Language::Java);
        }
        let snapshot = indexer.snapshot();
        let file = snapshot
            .file(&Url::parse("file:///work/p/Use.java").unwrap())
            .unwrap();
        offers(&snapshot, file, Position { line: 3, column }, None)
            .into_iter()
            .map(|offer| offer.name)
            .collect()
    };
    let on_the_class = names("Text.");
    assert!(on_the_class.contains(&"of".to_owned()), "{on_the_class:?}");
    assert!(!on_the_class.contains(&"compare".to_owned()), "{on_the_class:?}");
    let on_a_value = names("t.");
    assert!(on_a_value.contains(&"length".to_owned()), "{on_a_value:?}");
    assert!(!on_a_value.contains(&"compare".to_owned()), "{on_a_value:?}");
    let on_the_interface = names("Seq.");
    assert!(on_the_interface.contains(&"compare".to_owned()), "{on_the_interface:?}");
}
