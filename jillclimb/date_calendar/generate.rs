//! Extract English date labels from the pinned CLDR release.

#![forbid(unsafe_code)]

use std::env;
use std::fs;

use cldr_xml::{Element, select, without_comments};

fn main() {
    let mut paths = env::args_os().skip(1);
    let mut read = || without_comments(&fs::read_to_string(paths.next().unwrap()).unwrap());
    let english = read();
    let root = read();
    assert!(paths.next().is_none());
    println!("Tables {{ days: &[");
    let days = typed(&english, "calendar", "gregorian").unwrap();
    let days = typed(days.body(), "dayContext", "format").unwrap();
    for day in ["sun", "mon", "tue", "wed", "thu", "fri", "sat"] {
        let text = |width| {
            typed(days.body(), "dayWidth", width)
                .unwrap()
                .field("day", "type", Some(day))
                .unwrap()
        };
        labels(&text("wide"), &text("abbreviated"), &text("narrow"), 9);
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
        let sources = sources(&english, &root, name);
        println!("{name}: &[");
        for month in 1..=count {
            month_names(sources, &month.to_string(), None);
        }
        println!("],");
        if name == "hebrew" {
            println!("adar_two:");
            month_names(sources, "7", Some("leap"));
        }
    }
    eras(&english, &root);
    cycles(&root);
    println!("}}");
}

fn typed<'a>(xml: &'a str, key: &str, value: &str) -> Option<Element<'a>> {
    let mut matches =
        select(xml, key).filter(|e| e.attr("type") == Some(value) && e.attr("alt").is_none());
    let first = matches.next()?;
    assert!(matches.next().is_none(), "duplicate {key} {value}");
    Some(first)
}

fn sources<'a>(english: &'a str, root: &'a str, calendar: &str) -> [&'a str; 2] {
    [english, root].map(|source| typed(source, "calendar", calendar).map_or("", Element::body))
}

// CLDR aliases for these calendars fall back to stand-alone labels and
// abbreviated labels to wide. Leap Adar is distinct from ordinary Adar.
fn month_names(sources: [&str; 2], index: &str, year: Option<&str>) {
    let text = |width| {
        for source in sources {
            for context in ["format", "stand-alone"] {
                let Some(context) = typed(source, "monthContext", context) else {
                    continue;
                };
                let Some(width) = typed(context.body(), "monthWidth", width) else {
                    continue;
                };
                let mut entries = select(width.body(), "month").filter(|m| {
                    m.attr("type") == Some(index)
                        && m.attr("yeartype") == year
                        && m.attr("alt").is_none()
                });
                if let Some(entry) = entries.next() {
                    assert!(entries.next().is_none());
                    return Some(entry.text());
                }
            }
        }
        None
    };
    let long = text("wide").unwrap();
    let short = text("abbreviated");
    let narrow = text("narrow").unwrap();
    labels(&long, short.as_deref().unwrap_or(&long), &narrow, 14);
}

// The era index in LDML is independent of the canonical ECMAScript era.
fn eras(english: &str, root: &str) {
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
        let sources = sources(english, root, calendar);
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
            15,
        );
        println!("),");
    }
    println!("],");
}

fn cycles(root: &str) {
    let chinese = typed(root, "calendar", "chinese").unwrap();
    let years = typed(chinese.body(), "cyclicNameSet", "years").unwrap();
    let years = typed(years.body(), "cyclicNameWidth", "abbreviated").unwrap();
    println!("cycle: &[");
    for index in 1..=60 {
        let text = years
            .field("cyclicName", "type", Some(&index.to_string()))
            .unwrap();
        check(&text, 15);
        println!("{text:?},");
    }
    println!("],");
    for (field, context, width) in [
        ("leap", "format", "wide"),
        ("narrow_leap", "stand-alone", "narrow"),
        ("numeric_leap", "numeric", "all"),
    ] {
        let context = typed(chinese.body(), "monthPatternContext", context).unwrap();
        let width = typed(context.body(), "monthPatternWidth", width).unwrap();
        let pattern = width.field("monthPattern", "type", Some("leap")).unwrap();
        let suffix = pattern.strip_prefix("{0}").unwrap();
        check(suffix, 3);
        println!("{field}: {suffix:?},");
    }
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
