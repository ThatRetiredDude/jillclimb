//! Extract date labels from the pinned CLDR release.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::Path;

use cldr_xml::{Element, select, without_comments};
use date_language::Language;

// A regional override, the language, then root. Missing calendar data
// inherits at field granularity rather than hiding the entire parent.
type Sources<'a> = [&'a str; 3];

fn main() {
    let mut paths = env::args_os().skip(1);
    let rules = without_comments(&fs::read_to_string(paths.next().unwrap()).unwrap());
    let mut files = BTreeMap::new();
    for path in paths {
        let name = Path::new(&path).file_stem().unwrap().to_str().unwrap();
        let xml = without_comments(&fs::read_to_string(&path).unwrap());
        assert!(files.insert(name.replace('_', "-"), xml).is_none());
    }
    for &language in Language::ALL {
        // Egyptian Arabic differs only in its default numbering system.
        if language == Language::EgyptianArabic {
            continue;
        }
        let name = language.name();
        let (primary, region) = match name.split_once('-') {
            Some((base, _)) => (base, files[name].as_str()),
            None => (name, ""),
        };
        let sources = [region, &files[primary], &files["root"]];
        let symbol = name.to_ascii_uppercase().replace('-', "_");
        println!("static {symbol}: Names = Names {{");
        tables(sources, &rules, primary);
        println!("}};");
    }
}

fn tables(xml: Sources<'_>, rules: &str, primary: &str) {
    // Only English permits localized named zones longer than 26 units.
    // Keep its original, tighter label checks in the fixed renderer budget.
    let (day_width, month_width, era_width) = if primary == "en" {
        (9, 14, 15)
    } else {
        (10, 18, 23)
    };
    let gregorian = sources(xml, "gregorian");
    println!("days: &[");
    for day in ["sun", "mon", "tue", "wed", "thu", "fri", "sat"] {
        calendar_names(gregorian, "day", day, None, day_width);
    }
    println!("],");
    for (name, count) in [
        ("gregorian", 12),
        ("chinese", 12),
        ("coptic", 13),
        ("ethiopic", 13),
        ("hebrew", 13),
        ("indian", 12),
        ("islamic", 12),
        ("persian", 12),
    ] {
        let sources = sources(xml, name);
        println!("{name}: &[");
        for month in 1..=count {
            calendar_names(sources, "month", &month.to_string(), None, month_width);
        }
        println!("],");
        if name == "hebrew" {
            println!("adar_two:");
            calendar_names(sources, "month", "7", Some("leap"), month_width);
        }
    }
    eras(xml, era_width);
    cycles(sources(xml, "chinese"), era_width);
    periods(gregorian, rules, primary);
    let utc = xml
        .iter()
        .find_map(|source| {
            let zone = typed(source, "zone", "Etc/UTC")?;
            let long = select(zone.body(), "long").next()?;
            long.field("standard", "alt", None)
        })
        .unwrap();
    check(&utc, 26);
    println!("utc: {utc:?},");
    let gmt = xml
        .iter()
        .find_map(|source| select(source, "gmtFormat").next())
        .unwrap()
        .text();
    let gmt = gmt.strip_suffix("{0}").unwrap();
    check(gmt, 6);
    println!("gmt: {gmt:?},");
}

fn typed<'a>(xml: &'a str, key: &str, value: &str) -> Option<Element<'a>> {
    let mut matches =
        select(xml, key).filter(|e| e.attr("type") == Some(value) && e.attr("alt").is_none());
    let first = matches.next()?;
    assert!(matches.next().is_none(), "duplicate {key} {value}");
    Some(first)
}

fn sources<'a>(xml: Sources<'a>, calendar: &str) -> Sources<'a> {
    xml.map(|source| typed(source, "calendar", calendar).map_or("", Element::body))
}

// CLDR aliases for these calendars fall back to stand-alone labels and
// abbreviated labels to wide. Leap Adar is distinct from ordinary Adar.
fn calendar_names(sources: Sources<'_>, field: &str, id: &str, year: Option<&str>, max: usize) {
    let text = |width| name(sources, field, width, id, year);
    let long = text("wide").unwrap();
    let short = text("abbreviated");
    let narrow = text("narrow").unwrap();
    labels(&long, short.as_deref().unwrap_or(&long), &narrow, max);
}

// The era index in LDML is independent of the canonical ECMAScript era.
fn eras(xml: Sources<'_>, max: usize) {
    println!("eras: &[");
    for (calendar, era, index) in [
        ("gregorian", "bce", "0"),
        ("gregorian", "ce", "1"),
        ("buddhist", "be", "0"),
        ("coptic", "am", "1"),
        ("ethiopic", "aa", "0"),
        ("ethiopic", "am", "1"),
        ("hebrew", "am", "0"),
        ("indian", "shaka", "0"),
        ("islamic", "ah", "0"),
        ("islamic", "bh", "1"),
        ("japanese", "meiji", "232"),
        ("japanese", "taisho", "233"),
        ("japanese", "showa", "234"),
        ("japanese", "heisei", "235"),
        ("japanese", "reiwa", "236"),
        ("persian", "ap", "0"),
        ("roc", "broc", "0"),
        ("roc", "roc", "1"),
    ] {
        let sources = sources(xml, calendar);
        let text = |kind| {
            sources.iter().find_map(|source| {
                let entries = select(source, kind).next()?;
                Some(typed(entries.body(), "era", index)?.text())
            })
        };
        let short = text("eraAbbr").unwrap();
        let long = text("eraNames");
        let narrow = text("eraNarrow");
        println!("({calendar:?}, {era:?},");
        labels(
            long.as_deref().unwrap_or(&short),
            &short,
            narrow.as_deref().unwrap_or(&short),
            max,
        );
        println!("),");
    }
    println!("],");
}

fn cycles(chinese: Sources<'_>, max: usize) {
    let years = chinese
        .iter()
        .find_map(|source| {
            let set = typed(source, "cyclicNameSet", "years")?;
            typed(set.body(), "cyclicNameWidth", "abbreviated")
        })
        .unwrap();
    println!("cycle: &[");
    for index in 1..=60 {
        let text = years
            .field("cyclicName", "type", Some(&index.to_string()))
            .unwrap();
        check(&text, max);
        println!("{text:?},");
    }
    println!("],");
    for (field, context, width) in [
        ("leap", "format", "wide"),
        ("narrow_leap", "stand-alone", "narrow"),
        ("numeric_leap", "numeric", "all"),
    ] {
        let pattern = chinese
            .iter()
            .find_map(|source| {
                let context = typed(source, "monthPatternContext", context)?;
                let width = typed(context.body(), "monthPatternWidth", width)?;
                width.field("monthPattern", "type", Some("leap"))
            })
            .unwrap();
        let (before, after) = pattern.split_once("{0}").unwrap();
        check(&format!("{before}{after}"), 3);
        println!("{field}: ({before:?},{after:?}),");
    }
}

fn name(
    sources: Sources<'_>,
    kind: &str,
    width: &str,
    id: &str,
    year: Option<&str>,
) -> Option<String> {
    for source in sources {
        for context in ["format", "stand-alone"] {
            let Some(context) = typed(source, &format!("{kind}Context"), context) else {
                continue;
            };
            let Some(width) = typed(context.body(), &format!("{kind}Width"), width) else {
                continue;
            };
            let mut entries = select(width.body(), kind).filter(|entry| {
                entry.attr("type") == Some(id)
                    && entry.attr("yeartype") == year
                    && entry.attr("alt").is_none()
            });
            if let Some(entry) = entries.next() {
                assert!(entries.next().is_none());
                return Some(entry.text());
            }
        }
    }
    None
}

fn periods(gregorian: Sources<'_>, rules: &str, primary: &str) {
    for key in ["am", "pm"] {
        let text = name(gregorian, "dayPeriod", "abbreviated", key, None).unwrap();
        check(&text, 16);
        println!("{key}: {text:?},");
    }
    let rules = select(rules, "dayPeriodRuleSet")
        .find(|group| group.attr("type").is_none())
        .unwrap();
    let rules = select(rules.body(), "dayPeriodRules")
        .find(|group| {
            group
                .attr("locales")
                .unwrap()
                .split_whitespace()
                .any(|name| name == primary)
        })
        .unwrap();
    println!("periods: &[");
    for rule in select(rules.body(), "dayPeriodRule") {
        let id = rule.attr("type").unwrap();
        if id == "midnight" {
            continue;
        }
        let hour = |key| -> Option<u32> {
            Some(
                rule.attr(key)?
                    .strip_suffix(":00")
                    .unwrap()
                    .parse()
                    .unwrap(),
            )
        };
        let (start, end) = match hour("at") {
            Some(at) => (at, at),
            None => (hour("from").unwrap(), hour("before").unwrap()),
        };
        let text = |width| name(gregorian, "dayPeriod", width, id, None);
        let short = text("abbreviated").unwrap();
        println!("({start}, {end},");
        labels(
            text("wide").as_deref().unwrap_or(&short),
            &short,
            text("narrow").as_deref().unwrap_or(&short),
            16,
        );
        println!("),");
    }
    println!("],");
}

fn labels(long: &str, short: &str, narrow: &str, max: usize) {
    for text in [long, short, narrow] {
        check(text, max);
    }
    println!("Labels {{ long: {long:?}, short: {short:?}, narrow: {narrow:?} }},");
}

// Account for supplementary-plane digits in the renderer's fixed buffer.
fn check(text: &str, max: usize) {
    let units = text.encode_utf16().count() + text.bytes().filter(u8::is_ascii_digit).count();
    assert!(units <= max && units > 0, "{text}");
}
