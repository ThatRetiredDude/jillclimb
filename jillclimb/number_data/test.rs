//! Check generated CLDR coverage and field selection.
#![cfg(test)]
#![forbid(unsafe_code)]

use number_data::{Currency, LABEL_WIDTH, Unit, available_currencies};
use number_unit::available_units;

/// Currency defaults include fractional, whole, and three-place amounts.
/// English names, root symbols and open-ended tenders remain distinct.
#[test]
fn currencies() {
    let active = available_currencies();
    assert_eq!(active.len(), 153);
    assert!(active.clone().is_sorted());
    for code in active {
        let data = Currency::get(code).unwrap();
        assert!(!data.one.is_empty() && !data.other.is_empty());
        assert!(!data.symbol.is_empty() && !data.narrow.is_empty());
    }
    let usd = Currency::get("USD").unwrap();
    assert_eq!(usd.symbol, "$");
    assert_eq!(usd.other, "US dollars");
    assert_eq!(usd.digits, 2);
    assert_eq!(Currency::get("CAD").unwrap().narrow, "$");
    assert_eq!(Currency::get("JPY").unwrap().digits, 0);
    assert_eq!(Currency::get("KWD").unwrap().digits, 3);
    assert!(Currency::get("TTD").unwrap().display.contains(" & "));
    assert!(Currency::get("DEM").is_some());
    assert!(!available_currencies().any(|c| c == "DEM"));
    assert!(Currency::get("ZZZ").is_none());
}

/// All sanctioned units fit the generated bound, with compound-specific
/// patterns and denominator suffixes selected independently.
#[test]
fn labels() {
    for name in available_units() {
        let label = Unit::get(name).unwrap();
        for width in [&label.short, &label.narrow, &label.long] {
            for suffix in [Some(width.one), Some(width.other), width.per]
                .into_iter()
                .flatten()
            {
                assert!(!suffix.is_empty());
                assert!(2 * suffix.len() + 5 <= LABEL_WIDTH);
            }
        }
    }
    assert_eq!(Unit::get("mile-per-hour").unwrap().short.one, " mph");
    assert_eq!(Unit::get("hour").unwrap().short.per, Some("/h"));
    assert_eq!(Unit::get("foot").unwrap().long.other, " feet");
    assert_eq!(Unit::get("celsius").unwrap().short.one, "°C");
}
