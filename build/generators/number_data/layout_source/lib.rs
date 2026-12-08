//! Extract the supported number patterns from inherited LDML fields.
#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use jillclimb_cldr_xml::{Element, select};

#[derive(Default)]
struct Scale<'a> {
    patterns: BTreeMap<&'a str, String>,
}

/// Emit only the shape and literal text needed during formatting.
///
/// # Panics
/// Aborts generation if a required field or supported pattern is missing.
pub fn emit(numbers: &[&str]) {
    let symbols = sections(numbers, "symbols", "latn");
    for (field, key) in [
        ("decimal", "decimal"),
        ("group", "group"),
        ("approx", "approximatelySign"),
        ("nan", "nan"),
    ] {
        let value = symbols
            .iter()
            .find_map(|s| s.field(key, "alt", None))
            .unwrap();
        println!("{field}: {value:?},");
    }
    marks(numbers, "arab");
    marks(numbers, "arabext");
    let range = sections(numbers, "miscPatterns", "latn")
        .iter()
        .find_map(|s| s.field("pattern", "type", Some("range")))
        .unwrap();
    let range = range
        .strip_prefix("{0}")
        .unwrap()
        .strip_suffix("{1}")
        .unwrap();
    assert!(!range.is_empty() && !range.contains(['{', '}']));
    println!("range: {range:?},");
    // Repeated signs and symbols need separation. Keep any spacing
    // that is already part of the locale's range pattern.
    let mut spaced = range.to_owned();
    if !spaced.starts_with(char::is_whitespace) {
        spaced.insert(0, ' ');
    }
    if !spaced.ends_with(char::is_whitespace) {
        spaced.push(' ');
    }
    println!("spaced_range: {spaced:?},");

    let decimal = sections(numbers, "decimalFormats", "latn");
    let skeleton = standard(&decimal, "decimalFormat", None).unwrap();
    let whole = skeleton.strip_suffix(".###").unwrap();
    let secondary = secondary(whole);
    let minimum = numbers
        .iter()
        .find_map(|n| select(n, "minimumGroupingDigits").next())
        .unwrap()
        .text();
    assert!(matches!(minimum.as_str(), "1" | "2"));
    println!("secondary: {secondary}, minimum: {minimum},");

    let percent = sections(numbers, "percentFormats", "latn");
    let pattern = standard(&percent, "percentFormat", None).unwrap();
    let space = pattern
        .strip_prefix(whole)
        .unwrap()
        .strip_suffix('%')
        .unwrap();
    assert!(matches!(space, "" | "\u{a0}"));
    println!("percent_space: {space:?},");
    let arab = sections(numbers, "percentFormats", "arab");
    assert_eq!(
        standard(&arab, "percentFormat", None).as_deref(),
        Some("#,##0%")
    );

    let monetary = sections(numbers, "currencyFormats", "latn");
    let name = monetary
        .iter()
        .find_map(|s| s.field("unitPattern", "count", Some("other")))
        .unwrap();
    let space = name
        .strip_prefix("{0}")
        .unwrap()
        .strip_suffix("{1}")
        .unwrap();
    assert!(matches!(space, "" | " "));
    println!("name_space: {space:?},");
    let plain = standard(&monetary, "currencyFormat", Some("standard")).unwrap();
    let accounting = standard(&monetary, "currencyFormat", Some("accounting"));
    currency("standard", &plain);
    currency("accounting", accounting.as_deref().unwrap_or(&plain));
    let arabic = sections(numbers, "currencyFormats", "arab");
    currency(
        "arabic",
        &standard(&arabic, "currencyFormat", Some("standard")).unwrap(),
    );

    let short = compact(&decimal, "short");
    let long = compact(&decimal, "long");
    assert!(!short.is_empty());
    scales("short", &short);
    scales("long", if long.is_empty() { &short } else { &long });
}

fn marks(numbers: &[&str], system: &str) {
    let symbols = sections(numbers, "symbols", system);
    println!("{system}: Signs {{");
    for (key, ch) in [("plus", '+'), ("minus", '-')] {
        let name = format!("{key}Sign");
        let sign = symbols
            .iter()
            .find_map(|entry| entry.field(&name, "alt", None))
            .unwrap();
        let (before, after) = sign.split_once(ch).unwrap();
        assert!(
            before
                .chars()
                .chain(after.chars())
                .all(|c| matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}'))
        );
        println!("{key}: Label {{ before: {before:?}, after: {after:?} }},");
    }
    println!("}},");
}

fn sections<'a>(numbers: &[&'a str], field: &str, system: &str) -> Vec<Element<'a>> {
    numbers
        .iter()
        .filter_map(|n| select(n, field).find(|s| s.attr("numberSystem") == Some(system)))
        .collect()
}

fn standard(groups: &[Element<'_>], name: &str, kind: Option<&str>) -> Option<String> {
    let length = format!("{name}Length");
    for group in groups {
        let Some(data) = select(group.body(), &length).find(|p| p.attr("type").is_none()) else {
            continue;
        };
        if let Some(entry) = select(data.body(), name).find(|p| p.attr("type") == kind) {
            return entry.field("pattern", "alt", None);
        }
    }
    None
}

fn secondary(skeleton: &str) -> usize {
    match skeleton {
        "#,##0" => 3,
        "#,##,##0" => 2,
        _ => panic!("unsupported grouping {skeleton}"),
    }
}

fn currency(field: &str, pattern: &str) {
    let (positive, parentheses) = if let Some((positive, negative)) = pattern.split_once(';') {
        assert_eq!(negative, format!("({positive})"));
        (positive, true)
    } else {
        (pattern, false)
    };
    let (placement, amount) = if let Some(amount) = positive.strip_suffix("\u{a0}¤") {
        ("Suffix", amount)
    } else if let Some(amount) = positive.strip_prefix("¤\u{a0}") {
        ("SpacedPrefix", amount)
    } else {
        ("Prefix", positive.strip_prefix('¤').unwrap())
    };
    let secondary = secondary(amount.strip_suffix(".00").unwrap());
    println!(
        "{field}: CurrencyPattern {{ placement: Placement::{placement}, parentheses: {parentheses}, secondary: {secondary} }},"
    );
}

fn compact<'a>(groups: &[Element<'a>], width: &str) -> BTreeMap<usize, Scale<'a>> {
    let mut map = BTreeMap::<_, Scale>::new();
    for group in groups.iter().rev() {
        let Some(data) =
            select(group.body(), "decimalFormatLength").find(|f| f.attr("type") == Some(width))
        else {
            continue;
        };
        for pattern in select(data.body(), "pattern") {
            let value = pattern.attr("type").unwrap().strip_prefix('1').unwrap();
            assert!(value.bytes().all(|b| b == b'0'));
            let scale = map.entry(value.len()).or_default();
            let count = pattern.attr("count").unwrap();
            assert!(jillclimb_locale_source::is_category(count));
            scale.patterns.insert(count, pattern.text());
        }
    }
    map
}

fn scales(width: &str, entries: &BTreeMap<usize, Scale<'_>>) {
    println!("{width}: &[");
    let mut prior = None;
    for (&magnitude, scale) in entries {
        let pattern = &scale.patterns["other"];
        if pattern == "0" {
            assert!(prior.is_none());
            assert!(scale.patterns.values().all(|row| row == "0"));
            continue;
        }
        let fields = |text: &str| {
            let suffix = text.trim_start_matches('0');
            let extra = text.len() - suffix.len() - 1;
            let label = suffix.replace("'.'", ".");
            assert!(!label.is_empty() && !label.contains(['\'', '0']));
            (magnitude - extra, label)
        };
        let (power, other) = fields(pattern);
        let forms = jillclimb_locale_source::forms(
            &other,
            |count| {
                let (required, text) = fields(scale.patterns.get(count)?);
                assert_eq!(required, power);
                Some(text)
            },
            |label| format!("{label:?}"),
        );
        let row = (power, forms);
        if prior.as_ref() != Some(&row) {
            println!(
                "Compact {{ first: {magnitude}, power: {power}, forms: {} }},",
                row.1
            );
            prior = Some(row);
        }
    }
    println!("],");
}
