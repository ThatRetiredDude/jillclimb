//! Compile display names from pinned LDML.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::{env, fs};

use jillclimb_cldr_xml::{select, without_comments};

type Labels = BTreeMap<String, String>;

fn main() {
    let mut sources = BTreeMap::new();
    for path in env::args_os().skip(1) {
        let xml = without_comments(&fs::read_to_string(path).unwrap());
        let identity = select(&xml, "identity").next().unwrap();
        let language = select(identity.body(), "language").next().unwrap();
        let code = language.attr("type").unwrap().to_owned();
        assert!(sources.insert(code, xml).is_none());
    }
    let root = sources.remove("root").unwrap();
    assert!(
        sources
            .keys()
            .map(String::as_str)
            .eq(["ar", "en", "es", "fr"])
    );
    println!("Labels {{");
    let mut width = 0;
    for (id, xml) in sources {
        width = width.max(generate(&id, &xml, &root));
    }
    println!("language_width: {width},");
    println!("}}");
}

fn generate(id: &str, xml: &str, root: &str) -> usize {
    let display = select(xml, "localeDisplayNames").next().unwrap();
    let parent = select(root, "localeDisplayNames").next().unwrap();
    let pattern = |name: &str| {
        display
            .field(name, "alt", None)
            .or_else(|| parent.field(name, "alt", None))
            .unwrap()
    };
    assert_eq!(pattern("localePattern"), "{0} ({1})");
    let raw = pattern("localeSeparator");
    let separator = raw
        .strip_prefix("{0}")
        .unwrap()
        .strip_suffix("{1}")
        .unwrap();
    assert!(!separator.is_empty() && !separator.contains(['{', '}']));
    println!("{id}: Tables {{");
    println!("separator: {separator:?},");
    for (key, section) in [
        ("languages", "language"),
        ("regions", "territory"),
        ("scripts", "script"),
        ("calendars", "type"),
    ] {
        names(display.body(), key, section);
    }
    // A language, script, region and every localizable variant bound
    // the translated ID. Valid IDs cannot repeat a variant.
    let variants = names(display.body(), "variants", "variant");
    let width = 8 + 1 + 4 + 1 + 3 + variants.keys().map(|v| 1 + v.len()).sum::<usize>();
    println!("language_width: {width},");
    date_fields(
        select(xml, "fields").next().unwrap().body(),
        select(root, "fields").next().unwrap().body(),
    );
    currencies(id, xml);
    println!("}},");
    width
}

fn names(xml: &str, key: &str, element: &str) -> Labels {
    let mut long = Labels::new();
    let mut short = Labels::new();
    let mut standalone = Labels::new();
    for item in select(xml, element) {
        if item.attr("menu").is_some() {
            continue;
        }
        if element == "type"
            && (item.attr("key") != Some("calendar") || item.attr("scope").is_some())
        {
            continue;
        }
        let dest = match item.attr("alt") {
            None => &mut long,
            Some("short") => &mut short,
            Some("stand-alone") if element == "script" => &mut standalone,
            _ => continue,
        };
        let code = match (element, item.attr("type").unwrap()) {
            ("type", "gregorian") => "gregory",
            ("type", "ethiopic-amete-alem") => "ethioaa",
            (_, code) => code,
        };
        if element == "language" {
            assert!(code.split('_').count() <= 2);
        }
        let code = code.replace('_', "-").to_ascii_lowercase();
        assert!(code.is_ascii());
        assert!(dest.insert(code, item.text()).is_none());
    }
    if element == "script" {
        write("standalone", &standalone, &Labels::new(), &Labels::new());
    }
    write(key, &long, &short, &Labels::new());
    long
}

fn date_fields(xml: &str, root: &str) {
    let fields = [
        ("era", "era"),
        ("year", "year"),
        ("quarter", "quarter"),
        ("month", "month"),
        ("weekOfYear", "week"),
        ("weekday", "weekday"),
        ("day", "day"),
        ("dayPeriod", "dayperiod"),
        ("hour", "hour"),
        ("minute", "minute"),
        ("second", "second"),
        ("timeZoneName", "zone"),
    ];
    let labels = |suffix: &str| {
        let mut result = Labels::new();
        for (name, field) in fields {
            let key = format!("{field}{suffix}");
            let mut matches = select(xml, "field").filter(|tag| tag.attr("type") == Some(&key));
            let label = matches
                .next()
                .and_then(|item| item.field("displayName", "alt", None));
            assert!(matches.next().is_none());
            if let Some(text) = label {
                assert!(result.insert(name.to_owned(), text).is_none());
            } else {
                // Missing labels inherit an alias to the next wider field.
                assert!(!suffix.is_empty());
                let wider = if suffix == "-narrow" { "-short" } else { "" };
                let parent = select(root, "field")
                    .find(|tag| tag.attr("type") == Some(&key))
                    .unwrap();
                let alias = select(parent.body(), "alias").next().unwrap();
                assert_eq!(alias.attr("source"), Some("locale"));
                assert_eq!(
                    alias.attr("path").unwrap(),
                    format!("../field[@type='{field}{wider}']")
                );
            }
        }
        result
    };
    write("fields", &labels(""), &labels("-short"), &labels("-narrow"));
}

fn currencies(id: &str, xml: &str) {
    println!("currencies: &[");
    // Reuse the English currency labels in number_data.
    if id != "en" {
        let entries = select(xml, "currencies").next().unwrap();
        let mut labels = BTreeMap::new();
        for item in select(entries.body(), "currency") {
            if let Some(label) = item.field("displayName", "count", None) {
                let code = item.attr("type").unwrap();
                assert!(code.len() == 3 && code.bytes().all(|b| b.is_ascii_uppercase()));
                assert!(labels.insert(code, label).is_none());
            }
        }
        assert!(!labels.is_empty());
        for (code, label) in labels {
            println!("({code:?}, {label:?}),");
        }
    }
    println!("],");
}

fn write(key: &str, long: &Labels, short: &Labels, narrow: &Labels) {
    assert!(!long.is_empty());
    println!("{key}: Names {{");
    for (name, rows) in [("long", long), ("short", short), ("narrow", narrow)] {
        println!("{name}: &[");
        for (code, text) in rows {
            assert!(long.contains_key(code));
            println!("({code:?}, {text:?}),");
        }
        println!("],");
    }
    println!("}},");
}
