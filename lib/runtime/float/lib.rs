//! Deterministic rounding and conversions between IEEE 754 binary formats.
#![no_std]
#![forbid(unsafe_code)]

const NAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);
const TWO52: f64 = 4_503_599_627_370_496.0;
const HIDDEN_BIT: u64 = 1 << 52;
const FRACTION: u64 = HIDDEN_BIT - 1;

const BIAS: u32 = 1023;
const FRACTION_BITS: u32 = 52;
const UNIT_EXPONENT: u32 = BIAS + FRACTION_BITS;
const HALF: Format = Format {
    bias: 15,
    fraction_bits: 10,
    sign: 1 << 15,
};
const SINGLE: Format = Format {
    bias: 127,
    fraction_bits: 23,
    sign: 1 << 31,
};

#[derive(Clone, Copy)]
struct Format {
    bias: u32,
    fraction_bits: u32,
    sign: u32,
}

impl Format {
    const fn hidden_bit(self) -> u32 {
        1_u32.unbounded_shl(self.fraction_bits)
    }

    const fn infinity(self) -> u32 {
        self.sign.saturating_sub(self.hidden_bit())
    }

    // Round once from binary64, including at the subnormal and overflow
    // boundaries. Intermediates fit in u32 for both narrower formats.
    const fn encode(self, value: f64) -> u32 {
        if value.is_nan() {
            return self.infinity() | (self.hidden_bit() >> 1);
        }
        let sign = if value.is_sign_negative() {
            self.sign
        } else {
            0
        };
        let exponent = biased_exponent(value);
        if exponent > BIAS.saturating_add(self.bias) {
            return sign | self.infinity();
        }
        let first_normal = (BIAS + 1).saturating_sub(self.bias);
        let shift = FRACTION_BITS
            .saturating_sub(self.fraction_bits)
            .saturating_add(first_normal.saturating_sub(exponent));
        if shift > FRACTION_BITS + 1 {
            return sign;
        }
        // The rounded significand supplies the hidden bit for normal
        // numbers. Adding it permits a carry into the next exponent.
        let base = exponent
            .saturating_sub(first_normal)
            .unbounded_shl(self.fraction_bits);
        sign | base.saturating_add(round_significand(value, shift))
    }

    fn decode(self, bits: u32) -> f64 {
        let magnitude = bits & !self.sign;
        if magnitude > self.infinity() {
            return NAN;
        }
        let sign = if bits & self.sign == 0 { 0 } else { 1 << 63 };
        let raw = if magnitude == self.infinity() {
            f64::INFINITY.to_bits()
        } else if magnitude < self.hidden_bit() {
            // Each subnormal is an integer times 2^(1 - bias - fraction_bits).
            // Adjust the exact integer's binary64 exponent. Zero stays zero.
            let scale = self
                .bias
                .saturating_add(self.fraction_bits)
                .saturating_sub(1);
            f64::from(magnitude)
                .to_bits()
                .saturating_sub(u64::from(scale) << FRACTION_BITS)
        } else {
            let shift = FRACTION_BITS.saturating_sub(self.fraction_bits);
            let offset = u64::from(BIAS.saturating_sub(self.bias)) << FRACTION_BITS;
            u64::from(magnitude)
                .unbounded_shl(shift)
                .saturating_add(offset)
        };
        f64::from_bits(sign | raw)
    }
}

/// Round directly to binary16 without a binary32 intermediate.
pub const fn encode_half(value: f64) -> u16 {
    let [lo, hi, ..] = HALF.encode(value).to_le_bytes();
    u16::from_le_bytes([lo, hi])
}

/// Widen binary16, canonicalizing NaNs.
/// Checked by `//tests/suites/binary:binary_clients`.
pub fn decode_half(bits: u16) -> f64 {
    HALF.decode(u32::from(bits))
}

pub const fn encode_single(value: f64) -> u32 {
    SINGLE.encode(value)
}

pub fn decode_single(bits: u32) -> f64 {
    SINGLE.decode(bits)
}

/// Round to nearest, choosing the even integer on a tie.
pub const fn nearest(x: f64) -> f64 {
    let magnitude = x.abs();
    if magnitude >= TWO52 || x.is_nan() {
        return x;
    }
    // Consecutive floats in [2^52, 2^53] are one unit apart.
    ((TWO52 + magnitude) - TWO52).copysign(x)
}

/// Remove fractional bits while preserving the sign of zero.
pub const fn trunc(x: f64) -> f64 {
    let magnitude = x.abs();
    if magnitude >= TWO52 || x.is_nan() {
        return x;
    }
    let mut integral = nearest(magnitude);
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

/// Truncate a binary64 value toward zero, then reduce modulo 2^64. Non-finite
/// values and signed zeros become zero.
pub const fn to_int64(value: f64) -> i64 {
    let exponent = biased_exponent(value);
    let bits = significand(value);
    let distance = exponent.abs_diff(UNIT_EXPONENT);
    // Subnormals, zeros and non-finite inputs have distances greater than
    // 64, so both unbounded shifts give zero for those inputs.
    let magnitude = if exponent >= UNIT_EXPONENT {
        bits.unbounded_shl(distance)
    } else {
        bits.unbounded_shr(distance)
    };
    if value.is_sign_negative() {
        magnitude.wrapping_neg().cast_signed()
    } else {
        magnitude.cast_signed()
    }
}

/// Convert an i64 to a binary64 value with a single rounding at the addition.
pub fn from_int64(value: i64) -> f64 {
    let bits = value.cast_unsigned();
    let high = low_word(bits >> 32).cast_signed();
    f64::from(high) * 4_294_967_296.0 + f64::from(low_word(bits))
}

const fn biased_exponent(value: f64) -> u32 {
    low_word(value.to_bits() >> FRACTION_BITS) & 0x7ff
}

const fn significand(value: f64) -> u64 {
    (value.to_bits() & 0x000f_ffff_ffff_ffff) | (1 << FRACTION_BITS)
}

// All callers discard 29 through 53 bits of a normal number. Align the
// discarded bits with bit 63 so exactly 2^63 corresponds to a tie.
const fn round_significand(value: f64, shift: u32) -> u32 {
    let bits = significand(value);
    let whole = low_word(bits.unbounded_shr(shift));
    let remainder = bits.unbounded_shl(u64::BITS.saturating_sub(shift));
    let half = 1 << 63;
    if remainder > half || (remainder == half && whole & 1 != 0) {
        whole.saturating_add(1)
    } else {
        whole
    }
}

pub const fn low_word(value: u64) -> u32 {
    let [a, b, c, d, ..] = value.to_le_bytes();
    u32::from_le_bytes([a, b, c, d])
}
