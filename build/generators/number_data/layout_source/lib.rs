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
    let placement = match pattern.split_once(whole).unwrap() {
        ("%", "") => "Prefix",
        ("", "%") => "Suffix",
        ("", "\u{a0}%") => "SpacedSuffix",
        _ => panic!("unsupported percent pattern {pattern}"),
    };
    println!("percent: PercentPlacement::{placement},");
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
    // Compact currencies inherit the positive placement with an
    // implicit sign. A full negative subpattern can put the sign
    // inside a directional mark or use parentheses.
    let scaled = plain.split(';').next().unwrap();
    for system in ["latn", "arabext"] {
        marks(
            numbers,
            system,
            &plain,
            accounting.as_deref().unwrap_or(&plain),
            scaled,
        );
    }
    let arabic = sections(numbers, "currencyFormats", "arab");
    let monetary = standard(&arabic, "currencyFormat", Some("standard")).unwrap();
    marks(numbers, "arab", &monetary, &monetary, scaled);

    let short = compact(&decimal, "short");
    let long = compact(&decimal, "long");
    assert!(!short.is_empty());
    scales("short", &short);
    scales("long", if long.is_empty() { &short } else { &long });
}

fn marks(numbers: &[&str], system: &str, standard: &str, accounting: &str, scaled: &str) {
    let symbols = sections(numbers, "symbols", system);
    let symbol = |name: &str| {
        symbols
            .iter()
            .find_map(|entry| entry.field(name, "alt", None))
            .unwrap()
    };
    let plus = symbol("plusSign");
    let minus = symbol("minusSign");
    let percent = symbol("percentSign");
    // Saudi Arabic uses the Arabic percent sign even with Latin digits.
    let percent_sign = percent.chars().find(|&c| !directional(c)).unwrap();
    println!("{system}: Symbols {{");
    println!("plus: {},", sign(&plus, '+'));
    println!("minus: {},", sign(&minus, '-'));
    println!("percent: {},", sign(&percent, percent_sign));
    println!("percent_sign: {:?},", percent_sign.to_string());
    println!("exponential: {:?},", symbol("exponential"));
    currency("standard", standard, &plus, &minus);
    currency("accounting", accounting, &plus, &minus);
    currency("compact", scaled, &plus, &minus);
    println!("}},");
}

fn sign(text: &str, symbol: char) -> String {
    let (before, after) = text.split_once(symbol).unwrap();
    assert!(before.chars().chain(after.chars()).all(directional));
    format!("Label {{ before: {before:?}, after: {after:?} }}")
}

fn directional(c: char) -> bool {
    matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}')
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

fn currency(field: &str, pattern: &str, plus: &str, minus: &str) {
    let mut parts = pattern.split(';');
    let positive = parts.next().unwrap();
    let unsigned = positive.trim_start_matches(directional);
    let prefix = positive.strip_suffix(unsigned).unwrap();
    let (placement, amount) = if let Some(amount) = unsigned.strip_suffix("\u{a0}¤") {
        ("SpacedSuffix", amount)
    } else if let Some(amount) = unsigned.strip_suffix('¤') {
        ("Suffix", amount)
    } else if let Some(amount) = unsigned.strip_prefix("¤\u{a0}") {
        ("SpacedPrefix", amount)
    } else {
        ("Prefix", unsigned.strip_prefix('¤').unwrap())
    };
    let secondary = secondary(amount.strip_suffix(".00").unwrap());
    let negative = parts.next();
    assert!(parts.next().is_none());
    let parentheses = negative.is_some_and(|p| p == format!("({positive})"));
    let insert = |symbol| {
        if let Some(explicit) = negative
            && !parentheses
        {
            assert_eq!(explicit, format!("{prefix}-{unsigned}"));
            format!("{prefix}{symbol}")
        } else {
            format!("{symbol}{prefix}")
        }
    };
    let plus = sign(&insert(plus), '+');
    let negative = if parentheses {
        format!("Negative::Parentheses({:?})", format!("({prefix}"))
    } else {
        format!("Negative::Minus({})", sign(&insert(minus), '-'))
    };
    println!(
        "{field}: &CurrencyPattern {{ placement: Placement::{placement}, secondary: {secondary}, unsigned: {prefix:?}, plus: {plus}, negative: {negative} }},"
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
