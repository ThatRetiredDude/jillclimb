//! Deterministic Number operations on already coerced ECMAScript values.
#![no_std]
#![forbid(unsafe_code)]

use core::f64::consts::{LN_2, LN_10, LOG2_E, SQRT_2};

const TWO52: f64 = 4_503_599_627_370_496.0;
const HIDDEN_BIT: u64 = 1 << 52;
const FRACTION: u64 = HIDDEN_BIT - 1;

/// An extra significand keeps powers accurate when the exponent magnifies
/// a rounding error in log(base). Only intermediate, range-reduced values
/// use this representation.
#[derive(Clone, Copy)]
struct Extended {
    hi: f64,
    lo: f64,
}

impl Extended {
    const LN_2: Self = Self {
        hi: LN_2,
        lo: 2.319_046_813_846_299_6e-17,
    };
    const LN_10: Self = Self {
        hi: LN_10,
        lo: -2.170_756_223_382_249_4e-16,
    };

    const fn new(hi: f64) -> Self {
        Self { hi, lo: 0.0 }
    }

    // Recover the rounding error of a finite sum (Knuth's TwoSum).
    const fn sum(left: f64, right: f64) -> Self {
        let hi = left + right;
        let part = hi - left;
        let lo = (left - (hi - part)) + (right - part);
        Self { hi, lo }
    }

    const fn add(self, other: Self) -> Self {
        let sum = Self::sum(self.hi, other.hi);
        Self::sum(sum.hi, sum.lo + (self.lo + other.lo))
    }

    // Dekker's splitting method recovers the error of the leading
    // product without depending on fused operations in a host library.
    const fn mul(self, other: Self) -> Self {
        let (left, left_tail) = split(self.hi);
        let (right, right_tail) = split(other.hi);
        let hi = self.hi * other.hi;
        let error =
            ((left * right - hi) + left_tail * right + left * right_tail) + left_tail * right_tail;
        Self::sum(hi, error + (self.hi * other.lo + self.lo * other.hi))
    }

    const fn div(self, other: Self) -> Self {
        let quotient = self.hi / other.hi;
        let remainder = self.add(other.mul(Self::new(-quotient)));
        Self::sum(quotient, remainder.hi / other.hi)
    }
}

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

/// ECMA-262 `Number::exponentiate`, shared by `**` and `Math.pow`.
pub fn pow(base: f64, exponent: f64) -> f64 {
    if exponent.is_nan() {
        return f64::NAN;
    }
    if exponent == 0.0 {
        return 1.0;
    }
    if base.is_nan() {
        return f64::NAN;
    }

    let magnitude = base.abs();
    if exponent.is_infinite() {
        if magnitude.to_bits() == 1.0_f64.to_bits() {
            return f64::NAN;
        }
        return if (magnitude > 1.0) == (exponent > 0.0) {
            f64::INFINITY
        } else {
            0.0
        };
    }

    let integral = trunc(exponent).to_bits() == exponent.to_bits();
    let half = exponent * 0.5;
    let odd = integral && trunc(half).to_bits() != half.to_bits();
    let result = if magnitude.is_infinite() || magnitude == 0.0 {
        if magnitude.is_infinite() == (exponent > 0.0) {
            f64::INFINITY
        } else {
            0.0
        }
    } else if base < 0.0 && !integral {
        return f64::NAN;
    } else if magnitude.to_bits() == 1.0_f64.to_bits() {
        1.0
    } else {
        match exponent {
            1.0 => magnitude,
            -1.0 => magnitude.recip(),
            2.0 => magnitude * magnitude,
            0.5 => sqrt(magnitude),
            _ => {
                let logarithm = log_positive(magnitude);
                // Bound the operands before splitting. The closest
                // representable magnitude to 1 differs by at least 2^-53.
                let product = logarithm.hi * exponent;
                if product > 710.0 {
                    f64::INFINITY
                } else if product < -746.0 {
                    0.0
                } else {
                    exponential(logarithm.mul(Extended::new(exponent)))
                }
            }
        }
    };
    if odd && base.is_sign_negative() {
        -result
    } else {
        result
    }
}

pub fn log(x: f64) -> f64 {
    if x < 0.0 {
        f64::NAN
    } else if x == 0.0 {
        f64::NEG_INFINITY
    } else if x.is_finite() {
        log_positive(x).hi
    } else {
        x
    }
}

pub fn log2(x: f64) -> f64 {
    if x > 0.0 && x.is_finite() {
        log_positive(x).div(Extended::LN_2).hi
    } else {
        log(x)
    }
}

pub fn log10(x: f64) -> f64 {
    if x > 0.0 && x.is_finite() {
        log_positive(x).div(Extended::LN_10).hi
    } else {
        log(x)
    }
}

pub fn log1p(x: f64) -> f64 {
    if x == 0.0 {
        return x;
    }
    if x <= -1.0 || !x.is_finite() {
        return log(1.0 + x);
    }
    let value = Extended::sum(1.0, x);
    // The relative error in 1+x is at most 2^-53. Only the first
    // term of log(1 + lo/hi) contributes at binary64 precision.
    log_positive(value.hi)
        .add(Extended::new(value.lo / value.hi))
        .hi
}

pub fn exp(x: f64) -> f64 {
    if x.is_nan() {
        x
    } else if x > 710.0 {
        f64::INFINITY
    } else if x < -746.0 {
        0.0
    } else {
        exponential(Extended::new(x))
    }
}

pub fn expm1(x: f64) -> f64 {
    if x == 0.0 {
        return x;
    }
    if x.abs() <= 0.5 {
        expm1_reduced(Extended::new(x)).hi
    } else {
        exp(x) - 1.0
    }
}

pub fn cbrt(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    exponential(log_positive(x.abs()).div(Extended::new(3.0))).copysign(x)
}

const fn split(value: f64) -> (f64, f64) {
    let scaled = 134_217_729.0 * value; // 2^27 + 1
    let hi = scaled - (scaled - value);
    (hi, value - hi)
}

// x = m * 2^k where 1/sqrt(2) <= m <= sqrt(2).
fn log_positive(mut x: f64) -> Extended {
    let mut bias = 1023.0;
    if x < f64::MIN_POSITIVE {
        x *= TWO52;
        bias += 52.0;
    }
    let bits = x.to_bits();
    let mut exponent = (f64::from_bits(TWO52.to_bits() | (bits >> 52)) - TWO52) - bias;
    let mut mantissa = f64::from_bits(1.0_f64.to_bits() | (bits & FRACTION));
    if mantissa > SQRT_2 {
        mantissa *= 0.5;
        exponent += 1.0;
    }

    // log(m) = 2 * atanh(z). Since |z| < 0.172, the relative
    // remainder after z^35/35 is less than 1e-28.
    let z = Extended::new(mantissa - 1.0).div(Extended::sum(mantissa, 1.0));
    let square = z.mul(z);
    let mut term = z;
    let mut sum = z;
    for index in 1..=17_u8 {
        term = term.mul(square);
        sum = sum.add(term.div(Extended::new(2.0 * f64::from(index) + 1.0)));
    }
    Extended::LN_2
        .mul(Extended::new(exponent))
        .add(sum.mul(Extended::new(2.0)))
}

// e^x = 2^k * e^r where |r| <= log(2)/2. Input lies in [-746, 710].
fn exponential(x: Extended) -> f64 {
    let k = round(x.hi * LOG2_E);
    let reduced = x.add(Extended::LN_2.mul(Extended::new(-k)));
    let value = expm1_reduced(reduced).add(Extended::new(1.0));
    if k >= 1024.0 {
        value.hi * power_of_two(1023.0) * 2.0
    } else if k <= -1022.0 {
        // Round in units of the least subnormal. Keep the low part
        // when the high part alone would produce a spurious tie.
        let units = value.hi * power_of_two(k + 1074.0);
        let mut rounded = units;
        if units < TWO52 {
            rounded = (TWO52 + units) - TWO52;
            let residual = units - rounded;
            if residual >= 0.5 && value.lo > 0.0 {
                rounded += 1.0;
            } else if residual <= -0.5 && value.lo < 0.0 {
                rounded -= 1.0;
            }
        }
        rounded * f64::from_bits(1)
    } else {
        value.hi * power_of_two(k)
    }
}

fn expm1_reduced(x: Extended) -> Extended {
    // |x| <= 1/2. The Taylor remainder is less than 2e-26.
    let mut term = x;
    let mut sum = x;
    for index in 2..=20_u8 {
        term = term.mul(x).div(Extended::new(f64::from(index)));
        sum = sum.add(term);
    }
    sum
}

// k is an integer in [-1022, 1023]. In the 2^52 binade the fraction
// field directly encodes the integer offset from 2^52.
const fn power_of_two(k: f64) -> f64 {
    let bits = (TWO52 + (1023.0 + k)).to_bits() & FRACTION;
    f64::from_bits(bits << 52)
}
