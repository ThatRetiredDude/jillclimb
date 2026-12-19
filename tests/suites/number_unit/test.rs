//! Exercise the complete sanctioned unit grammar at its public boundary.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_number_unit::{Currency, SingleUnit, UNIT_WIDTH, Unit, available_units};

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

/// Every sanctioned unit and every ratio round-trip without truncation.
#[test]
fn all_units() {
    assert_eq!(available_units().len(), 45);
    assert!(available_units().is_sorted());
    let mut output = [0; UNIT_WIDTH];
    let mut longest = 0;
    for first in available_units() {
        let unit = Unit::parse(&units(first)).unwrap();
        assert_eq!(Unit::single(SingleUnit::parse(first).unwrap()), unit);
        assert_eq!(unit.names(), (first, None));
        assert_eq!(unit.identifier(&mut output), Some(first));
        for last in available_units() {
            let name = format!("{first}-per-{last}");
            assert_eq!(SingleUnit::parse(&name), None);
            longest = longest.max(name.len());
            let unit = Unit::parse(&units(&name)).unwrap();
            assert_eq!(unit.names(), (first, Some(last)));
            assert_eq!(unit.identifier(&mut output), Some(name.as_str()));
        }
    }
    assert_eq!(longest, UNIT_WIDTH);
}

/// Invalid spelling, confusable characters and nested ratios are rejected.
#[test]
fn invalid_units() {
    for name in [
        "",
        "Second",
        "seconds",
        "metre",
        "meter-per-",
        "-per-second",
        "mile-per-foot-per-day",
        "méter",
        "Kilometer",
        "hour\0",
    ] {
        assert_eq!(Unit::parse(&units(name)), None);
    }
    assert_eq!(Unit::parse(&[0xd800]), None);
    assert_eq!(Unit::parse(&[0x61; UNIT_WIDTH + 1]), None);
}

/// Currency identifiers allow unassigned codes and fold only ASCII letters.
#[test]
fn currencies() {
    for (name, code) in [("jPy", "JPY"), ("zzZ", "ZZZ")] {
        assert_eq!(Currency::parse(&units(name)).unwrap().code(), Some(code));
    }
    for name in ["", "ab", "ABCD", "x1z", "UſD", "UŞD", "KLM", "D\0E"] {
        assert_eq!(Currency::parse(&units(name)), None);
    }
    assert_eq!(Currency::parse(&[0x55, 0xd800, 0x44]), None);
}
