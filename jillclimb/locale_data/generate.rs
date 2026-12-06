//! Compile regional week, hour-cycle and script metadata from CLDR.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::{env, fs};

use cldr_xml::{attribute, elements};
use date_style::Calendar;
use language_tag::weekday_number;

fn main() {
    let mut inputs = env::args_os().skip(1);
    let data = fs::read_to_string(inputs.next().unwrap()).unwrap();
    let scripts = fs::read_to_string(inputs.next().unwrap()).unwrap();
    assert!(inputs.next().is_none());
    println!("Tables {{");
    preferences(&data, "hours", "regions", hours);
    preferences(&data, "calendarPreference", "territories", calendars);
    weeks(&data);
    directions(&scripts);
    println!("}}");
}

fn key<const N: usize>(value: &str) -> [u8; N] {
    assert!(value.is_ascii());
    let mut key = [0; N];
    key[..value.len()].copy_from_slice(value.as_bytes());
    key
}

fn hours(attrs: &str) -> Vec<&'static str> {
    let preferred = attribute(attrs, "preferred").unwrap();
    let allowed = attribute(attrs, "allowed").unwrap();
    let mut cycles = Vec::new();
    for format in std::iter::once(preferred).chain(allowed.split_whitespace()) {
        let cycle = match format {
            "K" => "h11",
            "h" | "hb" | "hB" => "h12",
            "H" => "h23",
            "k" => "h24",
            _ => panic!("unrecognized hour format {format}"),
        };
        if !cycles.contains(&cycle) {
            cycles.push(cycle);
        }
    }
    cycles
}

fn calendars(attrs: &str) -> Vec<&'static str> {
    // LDML calls the Gregorian calendar "gregorian". All returned
    // calendar types must be available to the date formatter.
    let mut result = Vec::new();
    for name in attribute(attrs, "ordering").unwrap().split_whitespace() {
        let value = if name == "gregorian" {
            Some(Calendar::Gregorian)
        } else {
            Calendar::parse(&name.encode_utf16().collect::<Vec<_>>())
        };
        if let Some(calendar) = value
            && !result.contains(&calendar.name())
        {
            result.push(calendar.name());
        }
    }
    if result.is_empty() {
        result.push(Calendar::Gregorian.name());
    }
    result
}

fn preferences(
    xml: &str,
    element: &str,
    attribute_name: &str,
    values: fn(&str) -> Vec<&'static str>,
) {
    let mut rows = BTreeMap::new();
    for (tag, attrs) in elements(xml) {
        if tag != element {
            continue;
        }
        let values = values(attrs);
        for locale in attribute(attrs, attribute_name).unwrap().split_whitespace() {
            let (lang, region) = locale.split_once('_').unwrap_or(("", locale));
            let entry = (key::<8>(lang), key::<3>(region));
            assert!(rows.insert(entry, values.clone()).is_none());
        }
    }
    let field = if element == "hours" {
        "hours"
    } else {
        "calendars"
    };
    println!("{field}:&[");
    for (key, values) in rows {
        println!("Choices {{ key:{key:?}, values:&{values:?} }},");
    }
    println!("],");
}

fn weeks(xml: &str) {
    let mut rows = BTreeMap::<[u8; 3], [Option<u8>; 3]>::new();
    for (tag, attrs) in elements(xml) {
        let index = match tag {
            "firstDay" => 0,
            "weekendStart" => 1,
            "weekendEnd" => 2,
            _ => continue,
        };
        if attribute(attrs, "alt").is_some() {
            continue;
        }
        let value: Vec<_> = attribute(attrs, "day").unwrap().encode_utf16().collect();
        let day = weekday_number(&value).unwrap();
        for region in attribute(attrs, "territories").unwrap().split_whitespace() {
            let entry = rows.entry(key(region)).or_default();
            assert!(entry[index].replace(day).is_none());
        }
    }
    let defaults = rows[b"001"].map(Option::unwrap);
    println!("world:{}, weeks:&[", week(defaults));
    for (region, partial) in rows {
        let mut complete = defaults;
        for (day, specific) in complete.iter_mut().zip(partial) {
            if let Some(n) = specific {
                *day = n;
            }
        }
        println!("({region:?}, {}),", week(complete));
    }
    println!("],");
}

fn week([first, start, end]: [u8; 3]) -> String {
    let weekend: Vec<_> = (1..=7)
        .filter(|&d| {
            if start <= end {
                (start..=end).contains(&d)
            } else {
                d <= end || d >= start
            }
        })
        .collect();
    assert!(!weekend.is_empty());
    format!("Week {{ first:{first},weekend:&{weekend:?} }}")
}

fn directions(metadata: &str) {
    let mut rows = BTreeMap::new();
    for line in metadata.lines() {
        let content = line.split('#').next().unwrap().trim();
        if content.is_empty() {
            continue;
        }
        let mut fields = content.split(';').map(str::trim);
        let script = fields.next().unwrap();
        assert_eq!(script.len(), 4);
        let dir = match fields.nth(5).unwrap() {
            "YES" => "rtl",
            "NO" => "ltr",
            "UNKNOWN" => continue,
            unknown => panic!("unrecognized direction {unknown}"),
        };
        assert!(rows.insert(key::<4>(script), dir).is_none());
    }
    println!("directions:&[");
    for (script, dir) in rows {
        println!("({script:?},{dir:?}),");
    }
    println!("],");
}
