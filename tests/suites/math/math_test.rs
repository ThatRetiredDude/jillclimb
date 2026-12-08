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
        same(input, jillclimb_math::round(input), expected);
    }
    same(-0.0, jillclimb_math::sign(-0.0), -0.0);
    same(0.0, jillclimb_math::sign(0.0), 0.0);
    same(f64::INFINITY, jillclimb_math::sign(f64::INFINITY), 1.0);
    same(
        f64::NEG_INFINITY,
        jillclimb_math::sign(f64::NEG_INFINITY),
        -1.0,
    );
    assert!(jillclimb_math::sign(f64::NAN).is_nan());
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
    same(x, jillclimb_math::trunc(x), x.trunc());
    same(x, jillclimb_math::ceil(x), x.ceil());
    same(x, jillclimb_math::floor(x), x.floor());
    let rounded = if x.fract() == -0.5 {
        x.ceil()
    } else {
        x.round()
    };
    same(x, jillclimb_math::round(x), rounded);
    same(x, jillclimb_math::sqrt(x), x.sqrt());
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

/// Exponentiation uses ECMAScript's NaN rules and derives the sign of
/// zero or infinity from integral parity, including the last odd float.
#[test]
fn exponentiation_boundaries() {
    const INF: f64 = f64::INFINITY;
    const NAN: f64 = f64::NAN;
    for (base, exponent, expected) in [
        (1.0, NAN, NAN),
        (NAN, -0.0, 1.0),
        (NAN, 0.0, 1.0),
        (NAN, 1.0, NAN),
        (1.0, INF, NAN),
        (-1.0, -INF, NAN),
        (-2.0, INF, INF),
        (-2.0, -INF, 0.0),
        (-0.5, INF, 0.0),
        (-0.5, -INF, INF),
        (-INF, 3.0, -INF),
        (-INF, 2.5, INF),
        (-INF, -3.0, -0.0),
        (-INF, -0.5, 0.0),
        (-0.0, 3.0, -0.0),
        (-0.0, 0.5, 0.0),
        (-0.0, -3.0, -INF),
        (-0.0, -0.5, INF),
        (-2.0, -0.5, NAN),
        (-1.0, 9_007_199_254_740_991.0, -1.0),
        (-1.0, 9_007_199_254_740_992.0, 1.0),
        (1.0, f64::MAX, 1.0),
        (1.0_f64.next_up(), f64::MAX, INF),
        (1.0_f64.next_down(), f64::MAX, 0.0),
        (-2.0, 1025.0, -INF),
        (-2.0, -1075.0, -0.0),
        (2.0, -1074.0, f64::from_bits(1)),
        (2.0, -1075.0_f64.next_down(), f64::from_bits(1)),
        (3.0, 33.0, 5_559_060_566_555_523.0),
        (-27.0, 3.0, -19_683.0),
        (10.0, 22.0, 1e22),
    ] {
        same(base, jillclimb_math::pow(base, exponent), expected);
    }
}

/// Powers of two and their binary logarithms are exact, including the
/// entire subnormal range.
#[test]
fn binary_exponents() {
    for exponent in -1074..=1023 {
        let power = if exponent < -1022 {
            f64::from_bits(1 << (exponent + 1074))
        } else {
            f64::from_bits(u64::try_from(exponent + 1023).unwrap() << 52)
        };
        let x = f64::from(exponent);
        same(x, jillclimb_math::pow(2.0, x), power);
        same(power, jillclimb_math::log2(power), x);
    }
}

/// Compare implementation-approximated operations within a few units
/// of the last place, sampling both the input and the result exponents.
#[test]
fn logarithms_and_exponentials() {
    for value in [
        -0.0,
        0.0,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NAN,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::from_bits(1),
        -1.0,
        1.0,
        -0.5,
        0.5,
        -746.0,
        -745.13,
        709.78,
        710.0,
    ] {
        check_transcendental(value.next_down());
        check_transcendental(value);
        check_transcendental(value.next_up());
    }
    let mut seed = 0xfe7b_9a30_9146_2f71;
    for _ in 0..8192 {
        let input = next_float(&mut seed);
        check_transcendental(input);
        let target = uniform(&mut seed) * 1456.0 - 746.0;
        near(target, jillclimb_math::exp(target), target.exp(), 1);
        for base in [input.abs(), 1.0_f64.next_up(), 1.0_f64.next_down()] {
            if base.is_finite() && base > 0.0 && base != 1.0 {
                let exponent = target / base.ln();
                near(
                    base,
                    jillclimb_math::pow(base, exponent),
                    base.powf(exponent),
                    1,
                );
            }
        }
    }
}

fn check_transcendental(x: f64) {
    near(x, jillclimb_math::log(x), x.ln(), 1);
    near(x, jillclimb_math::log2(x), x.log2(), 1);
    near(x, jillclimb_math::log10(x), x.log10(), 2);
    near(x, jillclimb_math::log1p(x), x.ln_1p(), 2);
    near(x, jillclimb_math::exp(x), x.exp(), 1);
    near(x, jillclimb_math::expm1(x), x.exp_m1(), 2);
    near(x, jillclimb_math::cbrt(x), x.cbrt(), 4);
}

#[track_caller]
fn near(input: f64, result: f64, expected: f64, tolerance: u64) {
    if !expected.is_finite() || expected == 0.0 {
        same(input, result, expected);
    } else {
        assert!(
            result.is_finite() && result.to_bits().abs_diff(expected.to_bits()) <= tolerance,
            "input {input:?}: got {result:?}, expected {expected:?}"
        );
    }
}

fn uniform(seed: &mut u64) -> f64 {
    let fraction = next_float(seed).to_bits() >> 12;
    f64::from_bits(1.0_f64.to_bits() | fraction) - 1.0
}

/// Trigonometric reduction preserves quadrants for huge inputs and
/// small remainders around multiples of pi/2.
#[test]
fn trigonometry() {
    for value in [
        0.0,
        -0.0,
        f64::NAN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::MAX,
        1.0,
        -1.0,
        0.25,
        0.75,
        1e22,
        1e300,
        6.638_352_604_327_647e28,
    ] {
        check_trig(value);
        check_trig(value.next_up());
        check_trig(value.next_down());
    }
    for exponent in 0..2047_u64 {
        let value = f64::from_bits(exponent << 52) * std::f64::consts::FRAC_PI_2;
        check_trig(value.next_down());
        check_trig(-value);
        check_trig(value.next_up());
    }
    let mut seed = 0x43d2_d04c_d91b_2ace;
    for _ in 0..8192 {
        let value = next_float(&mut seed);
        let other = next_float(&mut seed);
        near(
            value,
            jillclimb_math::atan2(value, other),
            value.atan2(other),
            2,
        );
        check_trig(value);
        check_trig(uniform(&mut seed) * 2.0 - 1.0);
    }
}

/// Axes, poles and non-finite inputs must resolve to the prescribed
/// angle, preserving the sign of vertical zero.
#[test]
fn atan2_special_cases() {
    let values = [
        0.0,
        -0.0,
        1.0,
        -1.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    for vertical in values {
        for horizontal in values {
            same(
                vertical,
                jillclimb_math::atan2(vertical, horizontal),
                vertical.atan2(horizontal),
            );
        }
    }
}

fn check_trig(x: f64) {
    near(x, jillclimb_math::sin(x), x.sin(), 1);
    near(x, jillclimb_math::cos(x), x.cos(), 1);
    near(x, jillclimb_math::tan(x), x.tan(), 2);
    near(x, jillclimb_math::atan(x), x.atan(), 2);
    near(x, jillclimb_math::acos(x), x.acos(), 3);
    near(x, jillclimb_math::asin(x), x.asin(), 3);
}

/// Hyperbolic functions retain accuracy near zero, their singularities
/// and the finite values beyond exp's overflow threshold.
#[test]
fn hyperbolic() {
    // Pinned Node, Bun and QuickJS-NG agree at this cancellation boundary.
    let next = (-1.0_f64).next_up();
    same(next, jillclimb_math::atanh(next), -18.714_973_875_118_524);
    for input in [
        0.0,
        -0.0,
        1.0,
        -1.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        f64::MAX,
        20.0,
        710.0,
        710.5,
        134_217_728.0,
    ] {
        check_hyperbolic(input);
        check_hyperbolic(input.next_down());
        check_hyperbolic(input.next_up());
    }
    let mut seed = 0x498d_0650_a7cf_b4ce;
    for _ in 0..8192 {
        check_hyperbolic(next_float(&mut seed));
        check_hyperbolic(uniform(&mut seed) * 2.0 - 1.0);
        check_hyperbolic(uniform(&mut seed) * 711.0);
    }
}

fn check_hyperbolic(x: f64) {
    near(x, jillclimb_math::sinh(x), x.sinh(), 3);
    near(x, jillclimb_math::cosh(x), x.cosh(), 3);
    near(x, jillclimb_math::tanh(x), x.tanh(), 3);
    near(x, jillclimb_math::asinh(x), x.asinh(), 3);
    near(x, jillclimb_math::acosh(x), x.acosh(), 3);
    // Use odd symmetry to avoid cancellation in std near -1.
    near(x, jillclimb_math::atanh(x), x.abs().atanh().copysign(x), 3);
}

/// A streamed norm handles mixed magnitudes, and infinity dominates
/// NaN independently of encounter order.
#[test]
fn hypot() {
    let cases: &[(&[f64], f64)] = &[
        (&[], 0.0),
        (&[-0.0, 0.0], 0.0),
        (&[3.0, -4.0, 12.0], 13.0),
        (&[f64::NAN, f64::NEG_INFINITY], f64::INFINITY),
        (&[f64::INFINITY, f64::NAN], f64::INFINITY),
        (&[1.0, f64::NAN], f64::NAN),
        (&[f64::MAX, f64::MAX], f64::INFINITY),
        (&[f64::from_bits(3), f64::from_bits(4)], f64::from_bits(5)),
    ];
    for &(values, expected) in cases {
        let mut sum = jillclimb_math::Hypot::default();
        for &value in values {
            sum.add(value);
        }
        same(expected, sum.result(), expected);
    }
    let mut seed = 0x10fb_726c_8dea_98ca;
    for _ in 0..8192 {
        let left = next_float(&mut seed);
        let right = next_float(&mut seed);
        let mut sum = jillclimb_math::Hypot::default();
        sum.add(left);
        same(left, sum.result(), left.abs());
        sum.add(right);
        near(left, sum.result(), left.hypot(right), 1);
    }
}
