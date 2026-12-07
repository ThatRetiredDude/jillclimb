//! Exact duration arithmetic at binary64 and calendar boundaries.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_duration::{Duration, Unit};

/// Mixed signs, fractional or non-finite fields, and calendar magnitudes
/// above 2^32 - 1 are invalid. Signed zero never escapes a getter.
#[test]
fn fields() {
    for invalid in [-1.0, f64::NAN, f64::INFINITY, 0.5, 4_294_967_296.0] {
        assert!(Duration::join([invalid, 1.0, 0.0], [0.0; 7]).is_none());
    }
    let duration = Duration::join([0.0, -4_294_967_295.0, -0.0], [0.0; 7]).unwrap();
    assert_eq!(duration.largest(), Unit::Month);
    assert_eq!(duration.sign(), -1);
    assert_eq!(duration.negated().sign(), 1);
    assert_eq!(duration.field(Unit::Week).to_bits(), 0);
    assert_eq!(duration.negated().field(Unit::Year).to_bits(), 0);
    let (head, tail) = duration.split();
    assert_eq!(Duration::join(head, tail), Some(duration));
}

/// Validate exact sums on either side of 2^53 seconds. A single rounded
/// nanosecond field cannot represent the last valid duration.
#[test]
fn exact_total() {
    let limit = (1i128 << 53) * 1_000_000_000;
    for total in [-limit + 1, -((1i128 << 64) + 1), -1, 0, 1, limit - 1] {
        let duration = Duration::balance([0.0; 3], total, Unit::Second).unwrap();
        assert_eq!(duration.day_time(), total);
        assert_eq!(duration.negated().day_time(), -total);
    }
    assert!(Duration::balance([0.0; 3], limit - 1, Unit::Nanosecond).is_none());
    assert!(Duration::balance([0.0; 3], limit, Unit::Second).is_none());
    assert!(Duration::balance([0.0; 3], i128::MIN, Unit::Day).is_none());
    let n = 1i128 << 82;
    let large = Duration::balance([0.0; 3], n, Unit::Nanosecond).unwrap();
    assert_eq!(large.day_time(), n);
    assert_eq!(
        large.field(Unit::Nanosecond).to_bits(),
        2.0f64.powi(82).to_bits()
    );
    let (head, mut tail) = Duration::balance([0.0; 3], limit - 1, Unit::Second)
        .unwrap()
        .split();
    tail[6] += 1.0;
    assert!(Duration::join(head, tail).is_none());
}

/// Units use exact case-sensitive singular or plural spellings.
#[test]
fn unit_names() {
    for unit in Unit::ALL {
        for spelling in [unit.plural(), unit.plural().trim_end_matches('s')] {
            assert_eq!(
                Unit::parse(&spelling.encode_utf16().collect::<Vec<_>>()),
                Some(unit)
            );
        }
    }
    assert!(Unit::parse(&b"hoursx".map(u16::from)).is_none());
}
