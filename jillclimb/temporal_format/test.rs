#![forbid(unsafe_code)]
#![cfg(test)]

use temporal_format::Fraction;

/// Automatic precision keeps leading zeros and omits a zero fraction.
#[test]
fn automatic_fraction() {
    for (nanos, expected) in [
        (0, ""),
        (1, ".000000001"),
        (40_002_000, ".040002"),
        (500_000_000, ".5"),
        (999_999_999, ".999999999"),
    ] {
        assert_eq!(Fraction::new(nanos, None).unwrap().to_string(), expected);
    }
}

/// Fixed precision truncates without rounding and preserves zero digits.
#[test]
fn fixed_fraction() {
    for precision in 0..=9 {
        for nanos in [0, 1, 12_345_600, 999_999_999] {
            let mut expected = format!(".{nanos:09}");
            if precision == 0 {
                expected.clear();
            } else {
                expected.truncate(usize::from(precision) + 1);
            }
            let fraction = Fraction::new(nanos, Some(precision)).unwrap();
            assert_eq!(fraction.to_string(), expected);
        }
    }
}

/// A malformed fraction never reaches a formatter.
#[test]
fn invalid_fraction() {
    assert!(Fraction::new(1_000_000_000, Some(0)).is_none());
    assert!(Fraction::new(u32::MAX, None).is_none());
    assert!(Fraction::new(0, Some(10)).is_none());
    assert!(Fraction::new(1, Some(u8::MAX)).is_none());
}
