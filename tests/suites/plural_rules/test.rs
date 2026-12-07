//! Compare plural selection with all samples in the pinned LDML data.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::{env, fs};

use jillclimb_cldr_xml::{select, without_comments};
use jillclimb_plural_rules::{Category, Kind, Locale};

fn locale(name: &str) -> Option<Locale> {
    Locale::lookup(&name.replace('_', "-").encode_utf16().collect::<Vec<_>>())
}

fn xml(key: &str) -> String {
    without_comments(&fs::read_to_string(env::var(key).unwrap()).unwrap())
}

fn parse(text: &str) -> (u64, u16, u16) {
    let (value, compact) = text.split_once('c').unwrap_or((text, "0"));
    let (_, tail) = value.split_once('.').unwrap_or((value, ""));
    (
        value.replace('.', "").parse().unwrap(),
        u16::try_from(tail.len()).unwrap(),
        compact.parse().unwrap(),
    )
}

fn check(locale: Locale, kind: Kind, sample: &str, category: &str) -> usize {
    let (low, high) = sample.split_once('~').unwrap_or((sample, sample));
    let (start, width, power) = parse(low);
    let (end, end_width, end_power) = parse(high);
    assert_eq!((width, power), (end_width, end_power));
    assert!(start <= end && end - start < 100);
    for value in start..=end {
        let text = value.to_string();
        let exponent = i32::try_from(text.len()).unwrap() - 1 - i32::from(width) + i32::from(power);
        let result = locale.select(
            kind,
            text.as_bytes(),
            exponent,
            width.saturating_sub(power),
            u32::from(power),
        );
        assert_eq!(
            result.name(),
            category,
            "{locale:?} {kind:?} {sample} at {value}"
        );
    }
    usize::try_from(end - start + 1).unwrap()
}

/// Each canonical locale must classify every supplied example, including
/// the interior points of sample ranges and expanded compact spellings.
#[test]
fn samples() {
    for (kind, key, expected) in [
        (Kind::Cardinal, "CARDINAL", (220, 12_186)),
        (Kind::Ordinal, "ORDINAL", (105, 2646)),
    ] {
        let mut locales = 0;
        let mut samples = 0;
        for group in select(&xml(key), "pluralRules") {
            for name in group.attr("locales").unwrap().split_whitespace() {
                let Some(locale) = locale(name) else {
                    assert!(matches!(
                        name,
                        "root" | "in" | "iw" | "ji" | "jw" | "mo" | "sh" | "tl"
                    ));
                    continue;
                };
                locales += 1;
                let mut names = Vec::new();
                for rule in select(group.body(), "pluralRule") {
                    let category = rule.attr("count").unwrap();
                    names.push(category);
                    for list in rule.body().split('@').skip(1) {
                        let (_, values) = list.split_once(' ').unwrap();
                        for sample in values.split(',').map(str::trim) {
                            if sample != "…" {
                                samples += check(locale, kind, sample, category);
                            }
                        }
                    }
                }
                let actual: Vec<_> = locale
                    .categories(kind)
                    .iter()
                    .map(|item| item.name())
                    .collect();
                assert_eq!(actual, names, "{locale:?}");
            }
        }
        assert_eq!((locales, samples), expected);
    }
}

/// Every pinned range pair must be reachable from its locale's categories
/// and return the declared result.
#[test]
fn ranges() {
    let mut count = 0;
    for group in select(&xml("RANGES"), "pluralRanges") {
        for name in group.attr("locales").unwrap().split_whitespace() {
            let locale = locale(name).unwrap();
            for entry in select(group.body(), "pluralRange") {
                let category = |key| {
                    let expected = entry.attr(key).unwrap();
                    *locale
                        .categories(Kind::Cardinal)
                        .iter()
                        .find(|c| c.name() == expected)
                        .unwrap()
                };
                assert_eq!(
                    locale.range(Kind::Cardinal, category("start"), category("end")),
                    category("result")
                );
                count += 1;
            }
        }
    }
    assert_eq!(count, 447);
}

/// A large integer or fraction must keep its low digits without aliasing
/// an exact small value. Visible padding affects f but not t.
#[test]
fn residues() {
    let digits = format!("1{}1", "0".repeat(600));
    for (name, exponent, fraction, expected) in [
        ("ru", 601, 0, Category::One),
        ("cy", 601, 0, Category::Other),
        ("br", 800, 0, Category::Many),
        ("si", -1, 602, Category::Other),
        ("is", -1, 608, Category::One),
        ("mk", -1, 608, Category::Other),
        ("mk", -1, 602, Category::One),
    ] {
        let result =
            locale(name)
                .unwrap()
                .select(Kind::Cardinal, digits.as_bytes(), exponent, fraction, 0);
        assert_eq!(result, expected, "{name}");
    }
    assert_eq!(
        locale("pt").unwrap().select(Kind::Cardinal, b"0", 0, 0, 0),
        Category::One
    );
    assert_eq!(
        locale("pt-PT")
            .unwrap()
            .select(Kind::Cardinal, b"0", 0, 0, 0),
        Category::Other
    );
    assert_eq!(
        locale("br").unwrap().categories(Kind::Ordinal),
        &[Category::Other]
    );
    assert!(locale("pt-pt").is_none());
}
