#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_length::{Length, array_length};

/// Length clamps where index rejects. Both truncate toward zero and map NaN to zero.
#[test]
fn numeric_conversions() {
    let max = 9_007_199_254_740_991;
    assert_eq!(Length::new(max), Some(Length::MAX));
    assert_eq!(Length::new(max + 1), None);
    assert_eq!(Length::new(usize::MAX), None);
    for (input, length, index) in [
        (f64::NAN, 0, Some(0)),
        (f64::NEG_INFINITY, 0, None),
        (-1.5, 0, None),
        (-0.9, 0, Some(0)),
        (-0.0, 0, Some(0)),
        (2.9, 2, Some(2)),
        (max as f64, max, Some(max)),
        ((max + 1) as f64, max, None),
        (f64::INFINITY, max, None),
    ] {
        let actual = Length::from_number(input);
        assert_eq!(actual.get(), length);
        assert_eq!(actual.number().to_bits(), (length as f64).to_bits());
        assert_eq!(Length::from_index(input).map(Length::get), index);
    }
}

/// Index, slice boundary and reverse search have distinct rules at the ends.
#[test]
fn relative_indices() {
    for length in [0, 1, 2, 37, 4_294_967_296, Length::MAX.get()] {
        let n = i64::try_from(length).unwrap();
        let len = Length::new(length).unwrap();
        for index in [i64::MIN, -n - 1, -n, -1, 0, 1, n - 1, n, n + 1, i64::MAX] {
            let pos = if index < 0 { n + index } else { index };
            let elem = (0..n).contains(&pos).then_some(pos as usize);
            assert_eq!(len.relative_index(index), elem);
            assert_eq!(len.clamped_index(index), pos.clamp(0, n) as usize);
            assert_eq!(len.last_index(index), usize::try_from(pos.min(n - 1)).ok());
        }
    }
}

/// Real arrays reject fractional or wrapped lengths and accept negative zero.
#[test]
fn exact_array_lengths() {
    for value in [0, 1, u32::MAX - 1, u32::MAX] {
        assert_eq!(array_length(f64::from(value)), Some(value));
    }
    assert_eq!(array_length(-0.0), Some(0));
    for value in [
        f64::NAN,
        f64::INFINITY,
        -1.0,
        0.5,
        f64::from_bits(1),
        4_294_967_296.0,
    ] {
        assert_eq!(array_length(value), None);
    }
}

/// Private counts and offsets round-trip through a Number exactly.
/// Coercions such as truncation or canonicalizing negative zero would hide corruption.
#[test]
fn saved_lengths() {
    for n in [0, 1, 4_294_967_297, Length::MAX.get()] {
        let length = Length::new(n).unwrap();
        assert_eq!(Length::from_exact(length.number()), Some(length));
    }
    for value in [
        -0.0,
        -1.0,
        f64::from_bits(1),
        0.5,
        9_007_199_254_740_992.0,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NAN,
    ] {
        assert_eq!(Length::from_exact(value), None);
    }
}
