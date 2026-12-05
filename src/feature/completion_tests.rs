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
