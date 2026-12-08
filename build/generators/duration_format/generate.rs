//! Check the shared digital clock profile against the pinned LDML.
#![forbid(unsafe_code)]

use std::env;

use jillclimb_cldr_xml::select;

fn main() {
    let sources = jillclimb_locale_source::load(env::args_os().skip(1));
    let root = &sources["root"];
    let separator = |system| {
        select(root, "symbols")
            .find(|entry| entry.attr("numberSystem") == Some(system))
            .unwrap()
            .field("timeSeparator", "alt", None)
            .unwrap()
    };
    let ordinary = separator("latn");
    let extended = separator("arabext");
    assert!(!ordinary.is_empty() && !extended.is_empty());
    // Current locale families agree on the separators. An override must
    // be represented separately before adding a family that differs.
    for (name, source) in &sources {
        for symbols in select(source, "symbols") {
            let system = symbols.attr("numberSystem").unwrap();
            if let Some(alias) = select(symbols.body(), "alias").next() {
                assert_ne!(system, "arabext");
                assert_eq!(alias.attr("source"), Some("locale"));
                assert_eq!(alias.attr("path"), Some("../symbols[@numberSystem='latn']"));
            }
            if let Some(mark) = symbols.field("timeSeparator", "alt", None) {
                let expected = if system == "arabext" {
                    &extended
                } else {
                    &ordinary
                };
                assert_eq!(&mark, expected, "{name}/{system}");
            }
        }
        // The duration pattern supplies hour width. The numbering
        // system's timeSeparator supplies the inter-field literals.
        for entry in select(source, "durationUnit") {
            if matches!(entry.attr("type"), Some("hm" | "hms")) {
                let pattern = entry.field("durationUnitPattern", "alt", None).unwrap();
                assert!(pattern.starts_with('h') && !pattern.starts_with("hh"));
            }
        }
    }
    println!("Clock {{ ordinary: {ordinary:?}, extended: {extended:?} }}");
}
