//! Compile English display names from pinned LDML.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::{env, fs};

use cldr_xml::{select, without_comments};

type Labels = BTreeMap<String, String>;

fn main() {
    let path = env::args_os().nth(1).unwrap();
    let xml = without_comments(&fs::read_to_string(path).unwrap());
    let display = select(&xml, "localeDisplayNames").next().unwrap();
    assert_eq!(
        display.field("localePattern", "alt", None).unwrap(),
        "{0} ({1})"
    );
    assert_eq!(
        display.field("localeSeparator", "alt", None).unwrap(),
        "{0}, {1}"
    );
    println!("Tables {{");
    for (key, section) in [
        ("languages", "language"),
        ("regions", "territory"),
        ("scripts", "script"),
        ("variants", "variant"),
        ("calendars", "type"),
    ] {
        names(display.body(), key, section);
    }
    date_fields(select(&xml, "fields").next().unwrap().body());
    println!("}}");
}

fn names(xml: &str, key: &str, element: &str) {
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
    if element == "variant" {
        // One language, script and region followed by every localizable
        // variant. Valid language IDs cannot repeat any variant.
        let width = 8 + 1 + 4 + 1 + 3 + long.keys().map(|v| 1 + v.len()).sum::<usize>();
        println!("language_width: {width},");
    }
    write(key, &long, &short, &Labels::new());
}

fn date_fields(xml: &str) {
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
            let item = matches.next().unwrap();
            assert!(matches.next().is_none());
            let text = item.field("displayName", "alt", None).unwrap();
            assert!(result.insert(name.to_owned(), text).is_none());
        }
        result
    };
    write("fields", &labels(""), &labels("-short"), &labels("-narrow"));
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
