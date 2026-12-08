//! Shared ECMA-402 and Temporal rounding modes.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::cmp::Ordering;

use jillclimb_rounding::RoundingMode;

const MODES: [RoundingMode; 9] = [
    RoundingMode::Ceil,
    RoundingMode::Floor,
    RoundingMode::Expand,
    RoundingMode::Trunc,
    RoundingMode::HalfCeil,
    RoundingMode::HalfFloor,
    RoundingMode::HalfExpand,
    RoundingMode::HalfTrunc,
    RoundingMode::HalfEven,
];

/// Rounding options match their complete, case-sensitive ECMAScript spellings.
#[test]
fn names() {
    let names = [
        "ceil",
        "floor",
        "expand",
        "trunc",
        "halfCeil",
        "halfFloor",
        "halfExpand",
        "halfTrunc",
        "halfEven",
    ];
    for (mode, name) in MODES.into_iter().zip(names) {
        assert_eq!(mode.name(), name);
        let mut units: Vec<_> = name.encode_utf16().collect();
        assert_eq!(RoundingMode::parse(&units), Some(mode));
        units.push(0);
        assert_eq!(RoundingMode::parse(&units), None);
    }
    assert_eq!(RoundingMode::parse(&b"halfeven".map(u16::from)), None);
    assert_eq!(RoundingMode::parse(&[0xd800]), None);
}

/// Negating the rounding mode and input sign preserves the choice of magnitude.
#[test]
fn duality() {
    for mode in MODES {
        let opposite = mode.negated();
        assert_eq!(opposite.negated(), mode);
        for halfway in [Ordering::Less, Ordering::Equal, Ordering::Greater] {
            for odd in [false, true] {
                assert_eq!(
                    mode.increase(true, halfway, odd),
                    opposite.increase(false, halfway, odd)
                );
            }
        }
    }
}
