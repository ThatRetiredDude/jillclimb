//! Fixed-width ECMAScript numeric conversions and `ArrayBuffer` element access.

#![no_std]

use core::fmt;

use climb_float::{HALF, SINGLE, low_word, nearest};

pub use climb_float::{from_int64, to_int64};

const NAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);
const TWO_TO_63: f64 = 9_223_372_036_854_775_808.0;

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

pub const fn to_uint8_clamp(value: f64) -> u8 {
    if value.is_nan() || value <= 0.5 {
        return 0;
    }
    if value >= 255.0 {
        return 255;
    }
    let [byte, ..] = to_int64(nearest(value)).to_le_bytes();
    byte
}

const fn canonicalize(value: f64) -> f64 {
    if value.is_nan() { NAN } else { value }
}
