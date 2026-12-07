#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::ErrorKind;
use jillclimb_math_sum::Sum;
use jillclimb_value::Value;

/// Accumulate exactly through transient overflow, cancellation and
/// both sides of a final rounding tie.
#[test]
fn boundaries() {
    let tiny = f64::from_bits(1);
    let half = f64::EPSILON * 0.5;
    let cases: &[(&[f64], f64)] = &[
        (&[], -0.0),
        (&[-0.0, -0.0], -0.0),
        (&[-0.0, 0.0], 0.0),
        (&[-1.0, 1.0, -0.0], 0.0),
        (&[f64::MAX, f64::MAX, -f64::MAX], f64::MAX),
        (&[-f64::MAX, -f64::MAX, f64::MAX], -f64::MAX),
        (&[f64::MAX, tiny, -f64::MAX], tiny),
        (&[1.0, half, tiny], 1.0_f64.next_up()),
        (&[1.0, half, -tiny], 1.0),
        (&[1.0, half], 1.0),
        (&[1.0_f64.next_up(), half], 1.0_f64.next_up().next_up()),
        (&[-1.0, -half, -tiny], (-1.0_f64).next_down()),
        (&[f64::MAX, 2.0_f64.powi(970)], f64::INFINITY),
        (&[f64::MAX, 2.0_f64.powi(970), -tiny], f64::MAX),
        (&[f64::MAX, f64::MAX], f64::INFINITY),
        (&[f64::INFINITY, f64::NEG_INFINITY], f64::NAN),
        (&[f64::NAN, f64::INFINITY], f64::NAN),
        (&[f64::NEG_INFINITY, f64::MAX, f64::MAX], f64::NEG_INFINITY),
    ];
    for &(terms, expected) in cases {
        check(terms, expected);
    }
}

/// Special values must never bypass subsequent input type checks.
#[test]
fn type_checks() {
    let mut sum = Sum::default();
    sum.add(Value::Number(f64::NAN)).unwrap();
    assert_eq!(sum.add(Value::Null), Err(ErrorKind::Type));
    assert_eq!(sum.add(Value::Boolean(true)), Err(ErrorKind::Type));
}

/// Every two-term sum must agree with one IEEE addition, even with
/// representable cancellation terms inserted between the addends.
#[test]
fn seeded_cancellation() {
    let mut seed = 0x5a1e_0104_dccc_74fe_u64;
    let mut sample = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        f64::from_bits(seed)
    };
    for _ in 0..8192 {
        let left = sample();
        let right = sample();
        let extra = sample();
        check(&[left, right], left + right);
        if extra.is_finite() {
            check(&[extra, left, right, -extra], left + right);
        }
    }
}

fn check(terms: &[f64], expected: f64) {
    let mut sum = Sum::default();
    for &term in terms {
        sum.add(Value::Number(term)).unwrap();
    }
    let actual = sum.result();
    if expected.is_nan() {
        assert!(actual.is_nan());
    } else {
        assert_eq!(actual.to_bits(), expected.to_bits(), "{terms:?}");
    }
}

/// A final low-order bit breaks a rounding tie across all possible
/// limb boundaries, independently of the sign of the exact sum.
#[test]
fn sticky_bits() {
    for exponent in 2..=2046_u64 {
        let value = f64::from_bits(exponent << 52);
        let half = 0.5 * (value.next_up() - value);
        let tiny = f64::from_bits(1);
        check(&[value, half], value);
        check(&[value, half, tiny], value.next_up());
        check(&[-value, -half, -tiny], (-value).next_down());
        check(&[value.next_up(), half, -tiny], value.next_up());
    }
}
