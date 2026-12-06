//! Extract English date fields and resolve the pinned CLDR width aliases.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::{env, fs};

use cldr_xml::{Element, select, without_comments};

const UNITS: [&str; 8] = [
    "second", "minute", "hour", "day", "week", "month", "quarter", "year",
];

fn main() {
    let mut paths = env::args_os().skip(1);
    let english = without_comments(&fs::read_to_string(paths.next().unwrap()).unwrap());
    let root = without_comments(&fs::read_to_string(paths.next().unwrap()).unwrap());
    println!("&[");
    for name in UNITS {
        let mut names = BTreeMap::new();
        let mut parent = String::new();
        println!("Unit {{ name: {name:?},");
        for (style, suffix) in [("long", ""), ("short", "-short"), ("narrow", "-narrow")] {
            let key = format!("{name}{suffix}");
            let base = find(&root, "field", &key);
            if parent.is_empty() {
                literals(base, &mut names);
            } else {
                let alias = select(base.body(), "alias").next().unwrap();
                assert_eq!(alias.attr("source"), Some("locale"));
                assert_eq!(
                    alias.attr("path").unwrap(),
                    format!("../field[@type='{parent}']")
                );
            }
            let field = find(&english, "field", &key);
            literals(field, &mut names);
            println!("{style}: Fields {{ names: &[");
            for (offset, text) in &names {
                println!("({offset}, {text:?}),");
            }
            println!("],");
            for tense in ["past", "future"] {
                let time = find(field.body(), "relativeTime", tense);
                println!("{tense}: Forms {{");
                for count in ["one", "other"] {
                    let text = time
                        .field("relativeTimePattern", "count", Some(count))
                        .unwrap();
                    let (before, after) = text.split_once("{0}").unwrap();
                    assert!(!before.contains(['{', '}']) && !after.contains(['{', '}']));
                    println!("{count}: Pattern {{before: {before:?}, after: {after:?}}},");
                }
                println!("}},");
            }
            println!("}},");
            parent = key;
        }
        println!("}},");
    }
    println!("]");
}

fn find<'a>(xml: &'a str, element: &str, key: &str) -> Element<'a> {
    let mut matches = select(xml, element).filter(|entry| entry.attr("type") == Some(key));
    let field = matches.next().unwrap();
    assert!(matches.next().is_none());
    field
}

fn literals(field: Element<'_>, names: &mut BTreeMap<i8, String>) {
    for item in select(field.body(), "relative") {
        let key = item.attr("type").unwrap();
        let offset: i8 = key.parse().unwrap();
        assert_eq!(offset.to_string(), key);
        names.insert(offset, item.text());
    }
}
