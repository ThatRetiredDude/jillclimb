//! Inherit LDML date fields in the same locales as the number formatter.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;

use jillclimb_cldr_xml::{Element, select};
use jillclimb_locale_source::SOURCES;

const UNITS: [&str; 8] = [
    "second", "minute", "hour", "day", "week", "month", "quarter", "year",
];

/// A shorter width inherits the preceding one through a root alias.
#[derive(Default)]
struct Field<'a> {
    names: BTreeMap<i8, String>,
    patterns: BTreeMap<(&'a str, &'a str), String>,
}

impl<'a> Field<'a> {
    fn overlay(&mut self, field: Element<'a>) {
        for item in select(field.body(), "relative") {
            let key = item.attr("type").unwrap();
            let index: i8 = key.parse().unwrap();
            assert_eq!(index.to_string(), key);
            self.names.insert(index, item.text());
        }
        for time in select(field.body(), "relativeTime") {
            let tense = time.attr("type").unwrap();
            assert!(matches!(tense, "past" | "future"));
            for item in select(time.body(), "relativeTimePattern") {
                let count = item.attr("count").unwrap();
                assert!(jillclimb_locale_source::is_category(count));
                self.patterns.insert((tense, count), item.text());
            }
        }
    }

    fn emit(&self, style: &str) {
        println!("{style}: &Fields {{ names: &[");
        for (offset, text) in &self.names {
            println!("({offset}, {text:?}),");
        }
        println!("],");
        for tense in ["past", "future"] {
            let fallback = &self.patterns[&(tense, "other")];
            let forms = jillclimb_locale_source::forms(
                fallback,
                |count| self.patterns.get(&(tense, count)),
                |text| {
                    if text.contains("{0}") {
                        format!("Pattern::Number({})", jillclimb_locale_source::label(text))
                    } else {
                        assert!(!text.is_empty() && !text.contains(['{', '}']));
                        format!("Pattern::Literal({text:?})")
                    }
                },
            );
            println!("{tense}: {forms},");
        }
        println!("}},");
    }
}

fn main() {
    let files = jillclimb_locale_source::load(env::args_os().skip(1));
    let mut fields = BTreeMap::new();
    for (source, xml) in &files {
        for entry in select(xml, "field") {
            let key = entry.attr("type").unwrap();
            assert!(fields.insert((source.as_str(), key), entry).is_none());
        }
    }
    println!("&[");
    for name in UNITS {
        println!("Unit {{ name: {name:?}, families: Families {{");
        for &(parents, _) in SOURCES {
            let language = parents[0].to_ascii_lowercase();
            let mut field = Field::default();
            let mut previous = String::new();
            println!("{language}: Widths {{");
            for (style, suffix) in [("long", ""), ("short", "-short"), ("narrow", "-narrow")] {
                let key = format!("{name}{suffix}");
                let root = fields[&("root", key.as_str())];
                if previous.is_empty() {
                    field.overlay(root);
                } else {
                    let alias = select(root.body(), "alias").next().unwrap();
                    assert_eq!(alias.attr("source"), Some("locale"));
                    assert_eq!(
                        alias.attr("path").unwrap(),
                        format!("../field[@type='{previous}']")
                    );
                }
                for &parent in parents.iter().rev() {
                    if let Some(&entry) = fields.get(&(parent, key.as_str())) {
                        field.overlay(entry);
                    }
                }
                field.emit(style);
                previous = key;
            }
            println!("}},");
        }
        println!("}} }},");
    }
    println!("]");
}
