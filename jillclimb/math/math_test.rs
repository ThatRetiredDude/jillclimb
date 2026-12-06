//! Differential tests of ECMAScript Number operations.
#![forbid(unsafe_code)]
#![cfg(test)]

/// Rounding preserves zero's sign and does not add 0.5 to the input,
/// which would misround numbers adjacent to a tie.
#[test]
fn rounding_boundaries() {
    for (input, expected) in [
        (0.5_f64.next_down(), 0.0),
        (0.5, 1.0),
        (-0.5, -0.0),
        ((-0.5_f64).next_down(), -1.0),
        (-1.5, -1.0),
        (4_503_599_627_370_495.5, 4_503_599_627_370_496.0),
        (4_503_599_627_370_497.0, 4_503_599_627_370_497.0),
    ] {
        same(input, math::round(input), expected);
    }
    same(-0.0, math::sign(-0.0), -0.0);
    same(0.0, math::sign(0.0), 0.0);
    same(f64::INFINITY, math::sign(f64::INFINITY), 1.0);
    same(f64::NEG_INFINITY, math::sign(f64::NEG_INFINITY), -1.0);
    assert!(math::sign(f64::NAN).is_nan());
}

/// Exact operations agree with host IEEE 754 operations at every exponent
/// boundary, subnormal binade and seeded full-width bit pattern.
#[test]
fn exact_operations() {
    for exponent in 0..=2047_u64 {
        let boundary = f64::from_bits(exponent << 52);
        for value in [boundary.next_down(), boundary, boundary.next_up()] {
            check_exact(value);
            check_exact(-value);
        }
    }
    for bit in 0..52 {
        let subnormal = f64::from_bits(1 << bit);
        check_exact(subnormal.next_down());
        check_exact(subnormal);
        check_exact(subnormal.next_up());
    }
    let mut seed = 0x0123_4567_89ab_cdef;
    for _ in 0..65_536 {
        check_exact(next_float(&mut seed));
    }
}

fn check_exact(x: f64) {
    same(x, math::trunc(x), x.trunc());
    same(x, math::ceil(x), x.ceil());
    same(x, math::floor(x), x.floor());
    let rounded = if x.fract() == -0.5 {
        x.ceil()
    } else {
        x.round()
    };
    same(x, math::round(x), rounded);
    same(x, math::sqrt(x), x.sqrt());
}

fn same(input: f64, result: f64, expected: f64) {
    if expected.is_nan() {
        assert!(result.is_nan(), "input {input:?}, result {result:?}");
    } else {
        assert_eq!(result.to_bits(), expected.to_bits(), "input {input:?}");
    }
}

fn next_float(state: &mut u64) -> f64 {
    *state ^= *state << 13;
    *state ^= *state >> 7;
    *state ^= *state << 17;
    f64::from_bits(*state)
}
