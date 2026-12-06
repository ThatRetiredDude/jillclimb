//! CLDR root order and ECMA-402 `CompareStrings` properties.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::env;
use std::fs;

use collation::{capacity, compare};
use collator_style::{CaseFirst, Sensitivity, Settings, Usage};
use policy::Fault;
use utf16::CodePoint;

fn units(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn order(settings: Settings, a: &[u16], b: &[u16]) -> Ordering {
    let size = capacity::<()>(a, b, || Ok(())).unwrap();
    compare::<()>(settings, a, b, &mut vec![0; size], || Ok(())).unwrap()
}

fn check(settings: Settings, a: &str, b: &str, expected: Ordering) {
    assert_eq!(
        order(settings, &units(a), &units(b)),
        expected,
        "{settings:?} {a:?} {b:?}"
    );
    assert_eq!(order(settings, &units(b), &units(a)), expected.reverse());
}

/// Every adjacent pair must have the same order, including ties, as the keys in
/// both CLDR 49 inventories. ECMA-402 stops before the fourth level.
#[test]
fn cldr_order() {
    for (name, ignore_punctuation) in [("NON_IGNORABLE", false), ("SHIFTED", true)] {
        let data = fs::read_to_string(env::var_os(name).unwrap()).unwrap();
        let settings = Settings {
            ignore_punctuation,
            ..Settings::default()
        };
        let mut count = 0;
        let mut previous = Vec::new();
        let mut previous_key: [Vec<u16>; 3] = Default::default();
        for line in data
            .lines()
            .filter(|line| !line.is_empty() && !line.starts_with('#'))
        {
            let mut current = Vec::new();
            let (points, comment) = line.split_once(';').unwrap();
            let mut levels = comment.rsplit_once('[').unwrap().1.split('|');
            let key = std::array::from_fn(|_| {
                levels
                    .next()
                    .unwrap()
                    .split_ascii_whitespace()
                    .map(|item| u16::from_str_radix(item, 16).unwrap())
                    .collect()
            });
            for point in points.split_ascii_whitespace() {
                let point = CodePoint::new(u32::from_str_radix(point, 16).unwrap()).unwrap();
                current.extend_from_slice(point.encode(&mut [0; 2]));
            }
            assert_eq!(
                order(settings, &previous, &current),
                previous_key.cmp(&key),
                "{name} #{count}: {previous:X?} vs {current:X?}"
            );
            previous = current;
            previous_key = key;
            count += 1;
        }
        assert_eq!(count, 210_186);
    }
}

/// Case weights must ignore primary ignorables. Accent differences take
/// priority over case differences unless sensitivity is case-only.
#[test]
fn sensitivity() {
    for case_first in [CaseFirst::False, CaseFirst::Lower, CaseFirst::Upper] {
        let lower = if case_first == CaseFirst::Upper {
            Ordering::Greater
        } else {
            Ordering::Less
        };
        for (sensitivity, case, accent) in [
            (Sensitivity::Base, Ordering::Equal, Ordering::Equal),
            (Sensitivity::Accent, Ordering::Equal, Ordering::Less),
            (Sensitivity::Case, lower, Ordering::Equal),
            (Sensitivity::Variant, lower, Ordering::Less),
        ] {
            let settings = Settings {
                case_first,
                sensitivity,
                ..Settings::default()
            };
            check(settings, "a", "A", case);
            check(settings, "a", "á", accent);
            check(settings, "é", "e\u{301}", Ordering::Equal);
            check(settings, "d", "a", Ordering::Greater);
            check(
                settings,
                "a\u{304}\u{327}",
                "a\u{327}\u{304}",
                Ordering::Equal,
            );
            check(settings, "각", "\u{1100}\u{1161}\u{11a8}", Ordering::Equal);
        }
    }
}

/// Punctuation shifting, discontiguous contractions, expansions, search
/// contractions and lone-surrogate implicit weights stay distinct.
#[test]
fn mappings() {
    let base = Settings {
        sensitivity: Sensitivity::Base,
        ..Settings::default()
    };
    check(base, "æ", "ae", Ordering::Equal);
    check(
        Settings {
            sensitivity: Sensitivity::Case,
            ..base
        },
        "⼀",
        "一",
        Ordering::Equal,
    );
    check(base, "и\u{327}\u{306}", "и", Ordering::Greater);
    check(base, "и\u{301}\u{306}", "и", Ordering::Equal);
    check(base, "l·", "l", Ordering::Equal);
    check(
        Settings {
            usage: Usage::Search,
            ..base
        },
        "l·",
        "l",
        Ordering::Greater,
    );
    let shifted = Settings {
        ignore_punctuation: true,
        ..Settings::default()
    };
    check(shifted, "a-\u{301}! b", "ab", Ordering::Equal);
    check(shifted, "a+b", "ab", Ordering::Less);
    assert_eq!(order(base, &[0xd800], &[0xd801]), Ordering::Less);
    assert_eq!(
        order(base, &[0xd83d, 0xde01], &[0xd83d, 0x20, 0xde01]),
        Ordering::Less
    );
}

/// Numeric collation uses significant digits across scripts and astral
/// code points, with no machine integer or arbitrary run-length limit.
#[test]
fn numbers() {
    let settings = Settings {
        numeric: true,
        ..Settings::default()
    };
    check(settings, "x00٢𝟛", "x23", Ordering::Equal);
    check(settings, "0", "000", Ordering::Equal);
    check(settings, "file9", "file10", Ordering::Less);
    check(settings, "109", "111", Ordering::Less);
    check(
        settings,
        &"9".repeat(1000),
        &format!("1{}", "0".repeat(1000)),
        Ordering::Less,
    );
    check(Settings::default(), "file9", "file10", Ordering::Greater);
}

/// Each visit to either input can be interrupted. Insufficient scratch
/// aborts the comparison before returning any ordering.
#[test]
fn cancellation_and_capacity() {
    let settings = Settings {
        numeric: true,
        ignore_punctuation: true,
        ..Settings::default()
    };
    let text = units("и\u{327}\u{306}0٢𝟛-ß각");
    let size = capacity::<()>(&text, &text, || Ok(())).unwrap();
    let mut scratch = vec![0; size];
    assert_eq!(
        compare::<()>(settings, &text, &text, &mut scratch[..size - 1], || Ok(())),
        Err(Fault::Capacity)
    );
    let mut steps = 0;
    assert_eq!(
        compare::<()>(settings, &text, &text, &mut scratch, || {
            steps += 1;
            Ok(())
        }),
        Ok(Ordering::Equal)
    );
    assert!(steps > size);
    for stop in 0..steps {
        let mut remaining = stop;
        assert_eq!(
            compare::<()>(settings, &text, &text, &mut scratch, || {
                if remaining == 0 {
                    return Err(Fault::Cancelled);
                }
                remaining -= 1;
                Ok(())
            }),
            Err(Fault::Cancelled)
        );
    }
}
