#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_cldr_xml::{select, without_comments};

/// Match complete element and attribute names and ignore commented data.
#[test]
fn selected_labels() {
    let xml = without_comments(
        r#"<parent><labels><!-- <label>hidden</label> -->
        <label data-alt="long">São Tomé &amp; Príncipe</label>
        <label alt="short">ST</label></labels><unused/></parent>"#,
    );
    let parent = select(&xml, "parent").next().unwrap();
    assert_eq!(
        parent.field("label", "alt", None).unwrap(),
        "São Tomé & Príncipe"
    );
    assert_eq!(parent.field("label", "alt", Some("short")).unwrap(), "ST");
    assert_eq!(parent.field("label", "alt", Some("long")), None);
    assert_eq!(select(parent.body(), "unused").next().unwrap().body(), "");
}

/// Only literal text and the pinned English ampersand escape are allowed.
#[test]
#[should_panic]
fn unresolved_entity() {
    select("<name>&value;</name>", "name")
        .next()
        .unwrap()
        .text();
}
