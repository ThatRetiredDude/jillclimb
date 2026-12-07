//! Deterministic Number operations on already coerced ECMAScript values.
#![no_std]
#![forbid(unsafe_code)]

use core::f64::consts::{FRAC_PI_4, LN_2, LN_10, LOG2_E, PI, SQRT_2};

const TWO52: f64 = 4_503_599_627_370_496.0;
const HIDDEN_BIT: u64 = 1 << 52;
const FRACTION: u64 = HIDDEN_BIT - 1;

// First 1216 fractional bits of 2/pi in descending order. These can
// be computed from pi = 16 atan(1/5) - 4 atan(1/239).
const TWO_OVER_PI: [u64; 19] = [
    0xa2f9_836e_4e44_1529,
    0xfc27_57d1_f534_ddc0,
    0xdb62_9599_3c43_9041,
    0xfe51_63ab_debb_c561,
    0xb724_6e3a_424d_d2e0,
    0x0649_2eea_09d1_921c,
    0xfe1d_eb1c_b129_a73e,
    0xe882_35f5_2ebb_4484,
    0xe99c_7026_b45f_7e41,
    0x3991_d639_8353_39f4,
    0x9c84_5f8b_bdf9_283b,
    0x1ff8_97ff_de05_980f,
    0xef2f_118b_5a0a_6d1f,
    0x6d36_7ecf_27cb_09b7,
    0x4f46_3f66_9e5f_ea2d,
    0x7527_bac7_ebe5_f17b,
    0x3d07_39f7_8a52_92ea,
    0x6bfb_5fb1_1f8d_5d08,
    0x5603_3046_fc7b_6bab,
];

/// Streaming Math.hypot accumulator. Binary scaling avoids premature
/// overflow and underflow when squaring large or tiny inputs.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hypot {
    scale: f64,
    sum: Extended,
}

impl Hypot {
    /// The caller must still convert every argument after Infinity or NaN.
    pub fn add(&mut self, x: f64) {
        if self.scale.is_infinite() || x.is_infinite() {
            self.scale = f64::INFINITY;
        } else if self.scale.is_nan() || x.is_nan() {
            self.scale = f64::NAN;
        } else if x != 0.0 {
            let binade = f64::from_bits(x.abs().to_bits() & !FRACTION);
            let scale = binade.max(f64::MIN_POSITIVE);
            if scale > self.scale {
                let factor = self.scale / scale;
                self.sum.hi *= factor * factor;
                self.sum.lo *= factor * factor;
                self.scale = scale;
            }
            let value = Extended::new(x / self.scale);
            self.sum = self.sum.add(value.mul(value));
        }
    }

    pub fn result(self) -> f64 {
        if self.scale.is_finite() {
            self.scale * sqrt(self.sum.hi)
        } else {
            self.scale
        }
    }
}

/// An extra significand keeps powers accurate when the exponent magnifies
/// a rounding error in log(base). Only intermediate, range-reduced values
/// use this representation.
#[derive(Clone, Copy, Debug, Default)]
struct Extended {
    hi: f64,
    lo: f64,
}

impl Extended {
    const PI: Self = Self {
        hi: PI,
        lo: 1.224_646_799_147_353_2e-16,
    };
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

    const fn neg(self) -> Self {
        Self {
            hi: -self.hi,
            lo: -self.lo,
        }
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
    let sum = odd_series(z, z.mul(z), 17);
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

pub fn sin(x: f64) -> f64 {
    sin_cos(x).0
}

pub fn cos(x: f64) -> f64 {
    sin_cos(x).1
}

pub fn tan(x: f64) -> f64 {
    let (sine, cosine) = sin_cos(x);
    sine / cosine
}

pub fn asin(x: f64) -> f64 {
    atan2(x, sqrt((1.0 - x) * (1.0 + x)))
}

pub fn acos(x: f64) -> f64 {
    atan2(sqrt((1.0 - x) * (1.0 + x)), x)
}

pub fn atan(x: f64) -> f64 {
    atan2(x, 1.0)
}

pub fn atan2(y: f64, x: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        return f64::NAN;
    }
    if y == 0.0 {
        return if x.is_sign_negative() {
            PI.copysign(y)
        } else {
            y
        };
    }

    let reflected = y.abs() > x.abs();
    let ratio = if reflected {
        x.abs() / y.abs()
    } else if y.is_infinite() {
        1.0 // x and y are both infinite.
    } else {
        y.abs() / x.abs()
    };
    let mut angle = atan_unit(ratio);
    if reflected {
        angle = Extended::PI.mul(Extended::new(0.5)).add(angle.neg());
    }
    if x.is_sign_negative() {
        angle = Extended::PI.add(angle.neg());
    }
    angle.hi.copysign(y)
}

// Reduce atan(x) for 0 <= x <= 1 using atan(x) - pi/4 = atan((x-1)/(x+1)).
fn atan_unit(x: f64) -> Extended {
    let (argument, offset) = if x > SQRT_2 - 1.0 {
        (
            Extended::sum(x, -1.0).div(Extended::sum(x, 1.0)),
            Extended::PI.mul(Extended::new(0.25)),
        )
    } else {
        (Extended::new(x), Extended::new(0.0))
    };
    // |argument| < 0.415, so the relative remainder is below 1e-26.
    offset.add(odd_series(argument, argument.mul(argument).neg(), 32))
}

// atan and atanh have the same odd-power series with opposite ratios.
fn odd_series(value: Extended, ratio: Extended, terms: u8) -> Extended {
    let mut term = value;
    let mut sum = value;
    for index in 1..=terms {
        term = term.mul(ratio);
        sum = sum.add(term.div(Extended::new(2.0 * f64::from(index) + 1.0)));
    }
    sum
}

fn sin_cos(x: f64) -> (f64, f64) {
    if !x.is_finite() {
        return (f64::NAN, f64::NAN);
    }
    if x == 0.0 {
        return (x, 1.0);
    }
    let (quadrant, reduced) = if x.abs() <= FRAC_PI_4 {
        (0, Extended::new(x.abs()))
    } else {
        reduce_angle(x.abs())
    };

    // Sine and cosine on [-pi/4, pi/4]. The first omitted term of
    // either power series is smaller than 5e-30.
    let step = reduced.mul(reduced).neg();
    let mut sine = reduced;
    let mut cosine = Extended::new(1.0);
    let mut sin_term = sine;
    let mut cos_term = cosine;
    for index in 1..=12_u8 {
        let twice = 2.0 * f64::from(index);
        sin_term = sin_term.mul(step).div(Extended::new(twice * (twice + 1.0)));
        cos_term = cos_term.mul(step).div(Extended::new(twice * (twice - 1.0)));
        sine = sine.add(sin_term);
        cosine = cosine.add(cos_term);
    }
    let (sine, cosine) = match quadrant {
        0 => (sine.hi, cosine.hi),
        1 => (cosine.hi, -sine.hi),
        2 => (-sine.hi, -cosine.hi),
        _ => (-cosine.hi, sine.hi),
    };
    (if x < 0.0 { -sine } else { sine }, cosine)
}

// Payne-Hanek reduction. Compute x * 2/pi modulo 4 with 126 fractional
// bits. Keeping only a single floating-point approximation to pi would
// lose even the quadrant for large arguments.
fn reduce_angle(x: f64) -> (u128, Extended) {
    let bits = x.to_bits();
    let significand = u128::from(HIDDEN_BIT | (bits & FRACTION));
    let biased = i32::try_from(bits >> 52).unwrap_or_default();
    // The leading word of 2/pi has weight 2^-64. The significand has
    // weight 2^(biased - 1023 - 52). Move the point 126 places right.
    let mut shift = biased.saturating_sub(1013);
    let mut turns = 0_u128;
    for &word in &TWO_OVER_PI {
        let product = significand.saturating_mul(u128::from(word));
        let part = if shift < 0 {
            product.checked_shr(shift.unsigned_abs())
        } else {
            product.checked_shl(shift.unsigned_abs())
        };
        // Shifts outside the 128-bit window contribute zero. Addition
        // wraps because only the quadrant and fraction are significant.
        turns = turns.wrapping_add(part.unwrap_or_default());
        shift = shift.saturating_sub(64);
    }

    let quadrant = turns.wrapping_add(1 << 125) >> 126;
    let fraction = turns & ((1 << 126) - 1);
    let negative = fraction >= 1 << 125;
    let distance = if negative {
        (1_u128 << 126).saturating_sub(fraction)
    } else {
        fraction
    };
    // Reading least significant words first gives distance / 2^128.
    // Multiplying by 2*pi converts the fractional turns back to radians.
    let mut reduced = Extended::new(0.0);
    for &word in distance.to_le_bytes().as_chunks::<4>().0 {
        reduced = reduced.add(Extended::new(f64::from(u32::from_le_bytes(word))));
        reduced.hi *= 1.0 / 4_294_967_296.0;
        reduced.lo *= 1.0 / 4_294_967_296.0;
    }
    let angle = reduced.mul(Extended::PI).mul(Extended::new(2.0));
    (quadrant, if negative { angle.neg() } else { angle })
}

pub fn sinh(x: f64) -> f64 {
    let magnitude = x.abs();
    let result = if magnitude > 20.0 {
        half_exp(magnitude)
    } else {
        let tail = expm1(magnitude);
        tail.midpoint(tail / (1.0 + tail))
    };
    result.copysign(x)
}

pub fn cosh(x: f64) -> f64 {
    if x.abs() > 20.0 {
        half_exp(x.abs())
    } else {
        let positive = exp(x.abs());
        positive.midpoint(positive.recip())
    }
}

pub fn tanh(x: f64) -> f64 {
    let magnitude = x.abs();
    if magnitude > 20.0 {
        return 1.0_f64.copysign(x);
    }
    let tail = expm1(2.0 * magnitude);
    (tail / (tail + 2.0)).copysign(x)
}

// Above 20 the omitted e^-x term changes sinh/cosh by less than
// 5e-18 in relative terms. Subtract log(2) before exponentiation
// to retain the finite values for which exp(x) alone overflows.
fn half_exp(x: f64) -> f64 {
    if x > 710.5 {
        f64::INFINITY
    } else {
        exponential(Extended::new(x).add(Extended::LN_2.neg()))
    }
}

pub fn asinh(x: f64) -> f64 {
    let magnitude = x.abs();
    let result = if magnitude > 134_217_728.0 {
        log(magnitude) + LN_2
    } else {
        let square = magnitude * magnitude;
        log1p(magnitude + square / (1.0 + sqrt(1.0 + square)))
    };
    result.copysign(x)
}

pub fn acosh(x: f64) -> f64 {
    if x < 1.0 {
        f64::NAN
    } else if x > 134_217_728.0 {
        log(x) + LN_2
    } else {
        let delta = x - 1.0;
        log1p(delta + sqrt(delta * (1.0 + x)))
    }
}

pub fn atanh(x: f64) -> f64 {
    let magnitude = x.abs();
    if magnitude > 1.0 {
        return f64::NAN;
    }
    (0.5 * log1p((2.0 * magnitude) / (1.0 - magnitude))).copysign(x)
}
