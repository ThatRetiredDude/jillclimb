//! Check generated CLDR coverage and field selection.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_number_data::{
    CANONICAL_CURRENCIES, Currency, Forms, LABEL_WIDTH, Table, available_currencies,
};
use jillclimb_number_locale::Locale;
use jillclimb_number_unit::available_units;
use jillclimb_plural_rules::Category;

const CATEGORIES: [Category; 6] = [
    Category::Zero,
    Category::One,
    Category::Two,
    Category::Few,
    Category::Many,
    Category::Other,
];

/// Currency defaults include fractional, whole, and three-place amounts.
/// English names, root symbols and open-ended tenders remain distinct.
#[test]
fn currencies() {
    let active = available_currencies();
    assert_eq!(active.len(), 153);
    assert!(active.clone().is_sorted());
    assert_eq!(active.clone().next(), Some("AED"));
    assert_eq!(active.clone().next_back(), Some("ZWG"));
    for &locale in Locale::ALL {
        for code in active.clone() {
            let data = Table::get(locale).currency(code).unwrap();
            assert_eq!(data.digits, Currency::get(code).unwrap().digits);
            for category in CATEGORIES {
                assert!(!data.name(category).is_empty());
            }
            assert!(!data.symbol.is_empty() && !data.narrow.is_empty());
        }
    }
    let usd = Currency::get("USD").unwrap();
    assert_eq!(usd.symbol, "$");
    assert_eq!(usd.name(Category::Other), "US dollars");
    assert_eq!(usd.digits, 2);
    assert_eq!(Currency::get("CAD").unwrap().narrow, "$");
    assert_eq!(Currency::get("JPY").unwrap().digits, 0);
    assert_eq!(Currency::get("KWD").unwrap().digits, 3);
    assert_eq!(
        Currency::get("TTD").unwrap().display,
        Some("Trinidad & Tobago Dollar")
    );
    let xad = Currency::get("XAD").unwrap();
    assert_eq!(xad.digits, 2);
    assert_eq!(xad.display, None);
    assert!(!xad.varies());
    assert_eq!(xad.name(Category::Other), "XAD");
    assert!(Currency::get("DEM").is_some());
    assert!(!available_currencies().any(|c| c == "DEM"));
    assert!(Currency::get("ZZZ").is_none());
}

/// Enumeration agrees with the shared formatting and display rows for every
/// well-formed currency. A fraction-digits entry alone is insufficient.
#[test]
fn canonical_currencies() {
    let mut named = CANONICAL_CURRENCIES.iter().copied();
    for a in b'A'..=b'Z' {
        for b in b'A'..=b'Z' {
            for c in b'A'..=b'Z' {
                let bytes = [a, b, c];
                let code = str::from_utf8(&bytes).unwrap();
                if let Some(name) = Currency::get(code).and_then(|c| c.display) {
                    assert!(!name.is_empty());
                    assert_eq!(named.next(), Some(code));
                }
            }
        }
    }
    assert!(named.next().is_none());
    assert!(CANONICAL_CURRENCIES.contains(&"DEM"));
    assert!(!CANONICAL_CURRENCIES.contains(&"XAD"));
}

/// All sanctioned units fit the generated bound, with compound-specific
/// patterns and denominator suffixes selected independently.
#[test]
fn labels() {
    for &locale in Locale::ALL {
        let table = Table::get(locale);
        for name in available_units() {
            let unit = table.unit(name).unwrap();
            for width in [&unit.short, &unit.narrow, &unit.long] {
                for label in CATEGORIES
                    .map(|c| width.label(c))
                    .into_iter()
                    .chain([width.per])
                {
                    let len = label.before.len() + label.after.len();
                    assert!(len > 0 && 2 * len <= LABEL_WIDTH);
                }
            }
        }
    }
    let english = Table::get(Locale::English);
    assert_eq!(
        english
            .unit("mile-per-hour")
            .unwrap()
            .short
            .label(Category::One)
            .after,
        " mph"
    );
    assert_eq!(english.unit("hour").unwrap().short.per.after, "/h");
    assert_eq!(
        english
            .unit("foot")
            .unwrap()
            .long
            .label(Category::Other)
            .after,
        " feet"
    );
    assert_eq!(
        english
            .unit("celsius")
            .unwrap()
            .short
            .label(Category::One)
            .after,
        "°C"
    );
    let japanese = Table::get(Locale::Japanese);
    let label = japanese
        .unit("mile-per-hour")
        .unwrap()
        .long
        .label(Category::Other);
    assert_eq!((label.before, label.after), ("時速 ", " マイル"));
}

/// Inheritance preserves local overrides, explicit unscaled patterns
/// and the highest available compact power in each display width.
#[test]
fn layouts() {
    for &locale in Locale::ALL {
        let table = Table::get(locale);
        assert!(matches!(table.secondary, 2 | 3));
        assert!(matches!(table.minimum, 1 | 2));
        for long in [false, true] {
            assert!(table.compact(i32::MIN, long).is_none());
            assert!(table.compact(i32::MAX, long).is_some());
        }
    }
    let de = Table::get(Locale::German);
    assert!(de.compact(5, false).is_none());
    assert_eq!(de.compact(5, true).unwrap().power(), 3);
    let india = Table::get(Locale::IndianEnglish);
    assert_eq!(
        (
            india.latn.standard.secondary,
            india.latn.accounting.secondary
        ),
        (2, 3)
    );
    assert_eq!(india.compact(11, false).unwrap().power(), 10);
    assert_eq!(india.compact(11, true).unwrap().power(), 7);
    assert_eq!(Table::get(Locale::Taiwan).nan, "非數值");
}

/// Missing categories use the default. Compact scales, currency names
/// and unit labels can make different choices for the same category.
#[test]
fn categories() {
    let forms = Forms {
        other: "other",
        more: &[(Category::Many, "many"), (Category::Few, "few")],
    };
    assert_eq!(forms.get(Category::Many), "many");
    assert_eq!(forms.get(Category::Few), "few");
    for category in [
        Category::Zero,
        Category::One,
        Category::Two,
        Category::Other,
    ] {
        assert_eq!(forms.get(category), "other");
    }
    let en = Table::get(Locale::English);
    let currency = en.currency("USD").unwrap();
    let unit = &en.unit("foot").unwrap().long;
    let scale = en.compact(3, false).unwrap().rounded(0);
    assert!(currency.varies());
    assert!(!scale.varies());
    assert_eq!(currency.name(Category::One), "US dollar");
    assert_eq!(unit.label(Category::One).after, " foot");
    for category in [
        Category::Zero,
        Category::Two,
        Category::Few,
        Category::Many,
        Category::Other,
    ] {
        assert_eq!(currency.name(category), "US dollars");
        assert_eq!(unit.label(category).after, " feet");
        assert_eq!(scale.label(category), "K");
    }
}
