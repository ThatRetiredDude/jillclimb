//! Fixed-width ECMAScript numeric conversions and `ArrayBuffer` element access.

#![no_std]
#![forbid(unsafe_code)]

use core::fmt;

const NAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);
const BIAS: u32 = 1023;
const FRACTION_BITS: u32 = 52;
const UNIT_EXPONENT: u32 = BIAS + FRACTION_BITS;
const TWO_TO_63: f64 = 9_223_372_036_854_775_808.0;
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ElementType {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float16,
    Float32,
    Float64,
    BigInt64,
    BigUint64,
}

impl ElementType {
    pub const fn size(self) -> usize {
        match self {
            Self::Int8 | Self::Uint8 | Self::Uint8Clamped => 1,
            Self::Int16 | Self::Uint16 | Self::Float16 => 2,
            Self::Int32 | Self::Uint32 | Self::Float32 => 4,
            Self::Float64 | Self::BigInt64 | Self::BigUint64 => 8,
        }
    }

    pub const fn is_bigint(self) -> bool {
        matches!(self, Self::BigInt64 | Self::BigUint64)
    }

    /// `RawBytesToNumeric` on exactly one element. All NaNs become one Number.
    pub fn get(self, bytes: &[u8], order: ByteOrder) -> Result<Numeric, Error> {
        let value = match self {
            Self::Int8 => f64::from(i8::from_le_bytes(order.read(bytes)?)),
            Self::Uint8 | Self::Uint8Clamped => f64::from(u8::from_le_bytes(order.read(bytes)?)),
            Self::Int16 => f64::from(i16::from_le_bytes(order.read(bytes)?)),
            Self::Uint16 => f64::from(u16::from_le_bytes(order.read(bytes)?)),
            Self::Int32 => f64::from(i32::from_le_bytes(order.read(bytes)?)),
            Self::Uint32 => f64::from(u32::from_le_bytes(order.read(bytes)?)),
            Self::Float16 => HALF.decode(u32::from(u16::from_le_bytes(order.read(bytes)?))),
            Self::Float32 => SINGLE.decode(u32::from_le_bytes(order.read(bytes)?)),
            Self::Float64 => canonicalize(f64::from_le_bytes(order.read(bytes)?)),
            Self::BigInt64 => return Ok(Numeric::BigInt64(i64::from_le_bytes(order.read(bytes)?))),
            Self::BigUint64 => {
                return Ok(Numeric::BigUint64(u64::from_le_bytes(order.read(bytes)?)));
            }
        };
        Ok(Numeric::Number(value))
    }

    /// `NumericToRawBytes` on exactly one element. The caller performs guest
    /// coercion and checks the view after any intervening user code. On error
    /// the entire slice is unchanged.
    pub fn set(self, bytes: &mut [u8], order: ByteOrder, value: Numeric) -> Result<(), Error> {
        if bytes.len() != self.size() {
            return Err(Error::InvalidSize);
        }
        let raw = match value {
            Numeric::Number(value) => match self {
                Self::Int8
                | Self::Uint8
                | Self::Int16
                | Self::Uint16
                | Self::Int32
                | Self::Uint32 => u64::from(to_uint32(value)),
                Self::Uint8Clamped => u64::from(to_uint8_clamp(value)),
                Self::Float16 => u64::from(HALF.encode(value)),
                Self::Float32 => u64::from(SINGLE.encode(value)),
                Self::Float64 => canonicalize(value).to_bits(),
                Self::BigInt64 | Self::BigUint64 => return Err(Error::TypeMismatch),
            },
            Numeric::BigInt64(value) if self.is_bigint() => value.cast_unsigned(),
            Numeric::BigUint64(value) if self.is_bigint() => value,
            Numeric::BigInt64(_) | Numeric::BigUint64(_) => return Err(Error::TypeMismatch),
        };
        for (slot, byte) in bytes.iter_mut().zip(raw.to_le_bytes()) {
            *slot = byte;
        }
        if order == ByteOrder::Big {
            bytes.reverse();
        }
        Ok(())
    }
}

/// `ArrayBuffer` numeric input or output. Before writing, reduce any larger
/// `BigInt` modulo 2^64. Both `BigInt` variants preserve those low 64 bits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Numeric {
    Number(f64),
    BigInt64(i64),
    BigUint64(u64),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ByteOrder {
    Little,
    Big,
}

impl ByteOrder {
    fn read<const N: usize>(self, bytes: &[u8]) -> Result<[u8; N], Error> {
        let Ok(mut raw) = <[u8; N]>::try_from(bytes) else {
            return Err(Error::InvalidSize);
        };
        if self == Self::Big {
            raw.reverse();
        }
        Ok(raw)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidSize,
    TypeMismatch,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidSize => "invalid ArrayBuffer element size",
            Self::TypeMismatch => "cannot mix Number and BigInt elements",
        })
    }
}

impl core::error::Error for Error {}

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

/// `Math.f16round` after `ToNumber`. Direct conversion avoids double rounding.
pub fn f16round(value: f64) -> f64 {
    HALF.decode(HALF.encode(value))
}

/// `Math.fround` after `ToNumber`.
pub fn fround(value: f64) -> f64 {
    SINGLE.decode(SINGLE.encode(value))
}

pub const fn to_int32(value: f64) -> i32 {
    to_uint32(value).cast_signed()
}

pub const fn to_uint32(value: f64) -> u32 {
    low_word(to_int64(value).cast_unsigned())
}

/// `ToUint16` after `ToNumber`, including for `String.fromCharCode`.
pub const fn to_uint16(value: f64) -> u16 {
    let [a, b, ..] = to_uint32(value).to_le_bytes();
    u16::from_le_bytes([a, b])
}

/// `ToIntegerOrInfinity` after `ToNumber`, clamped to the range of i64.
/// Use only for operations that subsequently bound their operand within
/// this range, such as indexing a string. NaN becomes zero.
pub const fn to_integer_saturating(value: f64) -> i64 {
    if value >= TWO_TO_63 {
        i64::MAX
    } else if value <= -TWO_TO_63 {
        i64::MIN
    } else {
        to_int64(value)
    }
}

/// Truncate a Number toward zero, then reduce modulo 2^64. Non-finite
/// Numbers and signed zeros become zero, as with `ToInt32`.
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

/// Convert an i64 to a Number with a single rounding at the addition.
pub fn from_int64(value: i64) -> f64 {
    let bits = value.cast_unsigned();
    let high = low_word(bits >> 32).cast_signed();
    f64::from(high) * 4_294_967_296.0 + f64::from(low_word(bits))
}

pub const fn to_uint8_clamp(value: f64) -> u8 {
    if value.is_nan() || value <= 0.5 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    let shift = UNIT_EXPONENT.saturating_sub(biased_exponent(value));
    let [byte, ..] = round_significand(value, shift).to_le_bytes();
    byte
}

const fn canonicalize(value: f64) -> f64 {
    if value.is_nan() { NAN } else { value }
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

const fn low_word(value: u64) -> u32 {
    let [a, b, c, d, ..] = value.to_le_bytes();
    u32::from_le_bytes([a, b, c, d])
}
