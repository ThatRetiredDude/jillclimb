//! Deterministic Number operations on already coerced ECMAScript values.
#![no_std]
#![forbid(unsafe_code)]

const TWO52: f64 = 4_503_599_627_370_496.0;
const HIDDEN_BIT: u64 = 1 << 52;
const FRACTION: u64 = HIDDEN_BIT - 1;

/// Remove fractional bits while preserving the sign of zero.
pub const fn trunc(x: f64) -> f64 {
    let magnitude = x.abs();
    if magnitude >= TWO52 || x.is_nan() {
        return x;
    }
    // Consecutive floats in [2^52, 2^53] are one unit apart.
    let mut integral = (TWO52 + magnitude) - TWO52;
    if integral > magnitude {
        integral -= 1.0;
    }
    integral.copysign(x)
}

pub const fn floor(x: f64) -> f64 {
    let integral = trunc(x);
    if integral > x {
        integral - 1.0
    } else {
        integral
    }
}

pub const fn ceil(x: f64) -> f64 {
    let integral = trunc(x);
    if integral < x {
        integral + 1.0
    } else {
        integral
    }
}

/// ECMAScript rounds half integers toward positive infinity.
pub const fn round(x: f64) -> f64 {
    let integral = trunc(x);
    let fraction = x - integral;
    if fraction >= 0.5 {
        integral + 1.0
    } else if fraction < -0.5 {
        integral - 1.0
    } else {
        integral
    }
}

pub const fn sign(x: f64) -> f64 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        x
    }
}

/// Correctly rounded square root, including subnormal inputs.
pub fn sqrt(mut x: f64) -> f64 {
    if x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 || !x.is_finite() {
        return x;
    }

    let mut bias = 1023;
    if x < f64::MIN_POSITIVE {
        x *= TWO52;
        bias = 1023 - 52;
    }
    // The result is always normal. Make the exponent even, then take
    // the integer square root in units of the resulting significand.
    let bits = x.to_bits();
    let double_exponent = (bits >> 52).saturating_add(bias);
    let mut radicand = u128::from((bits & FRACTION) | HIDDEN_BIT) << 52;
    if double_exponent & 1 != 0 {
        radicand <<= 1;
    }

    // The integer root has 53 bits. Its rounding midpoint squares to
    // root² + root + 1/4, which an integer radicand cannot equal.
    let root = radicand.isqrt();
    let round_up = radicand > root.saturating_mul(root).saturating_add(root);
    let significand = u64::try_from(root)
        .unwrap_or_default()
        .saturating_add(u64::from(round_up));
    let exponent = (double_exponent >> 1) << 52;
    f64::from_bits(exponent.saturating_add(significand.saturating_sub(HIDDEN_BIT)))
}
