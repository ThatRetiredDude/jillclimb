//! Fixed-width ECMAScript numeric conversions and `ArrayBuffer` element access.

#![no_std]

use core::fmt;

use climb_float::{decode_half, decode_single, encode_half, encode_single, low_word, nearest};

pub use climb_float::{from_int64, to_int64};

// One declaration ties the tag, its storage and the guest stride together.
macro_rules! elements {
    ($($name:ident($bits:ty)),* $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum ElementType {
            $($name,)*
        }

        impl ElementType {
            pub const fn size(self) -> usize {
                match self {
                    $(Self::$name => size_of::<$bits>(),)*
                }
            }

            pub const fn zero(self) -> Element {
                match self {
                    $(Self::$name => Element::$name([0; size_of::<$bits>()]),)*
                }
            }
        }

        /// Storage for exactly one element. Copy the bytes directly to preserve
        /// NaN payloads. Decode only when a numeric conversion is required.
        /// Checked by `//tests/suites/binary:binary_clients`.
        #[derive(Clone, Copy)]
        pub enum Element {
            $($name([u8; size_of::<$bits>()]),)*
        }

        impl Element {
            pub const fn bytes(&self) -> &[u8] {
                match self {
                    $(Self::$name(bytes) => bytes,)*
                }
            }

            pub const fn bytes_mut(&mut self) -> &mut [u8] {
                match self {
                    $(Self::$name(bytes) => bytes,)*
                }
            }
        }
    };
}

const NAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);
const TWO_TO_63: f64 = 9_223_372_036_854_775_808.0;

elements! {
    Int8(i8), Uint8(u8), Uint8Clamped(u8),
    Int16(i16), Uint16(u16),
    Int32(i32), Uint32(u32),
    Float16(u16), Float32(u32), Float64(u64),
    BigInt64(i64), BigUint64(u64),
}

impl ElementType {
    pub const fn is_bigint(self) -> bool {
        matches!(self, Self::BigInt64 | Self::BigUint64)
    }

    /// Accept an untyped slice at the boundary.
    pub fn get(self, bytes: &[u8], order: ByteOrder) -> Result<Numeric, Error> {
        let mut raw = self.zero();
        let slot = raw.bytes_mut();
        if bytes.len() != slot.len() {
            return Err(Error::InvalidSize);
        }
        slot.copy_from_slice(bytes);
        Ok(raw.decode(order))
    }

    /// A size error precedes a type error. Neither changes the slice.
    pub fn set(self, bytes: &mut [u8], order: ByteOrder, value: Numeric) -> Result<(), Error> {
        let mut raw = self.zero();
        let converted = raw.set(value);
        raw.reorder(order);
        let encoded = raw.bytes();
        if bytes.len() != encoded.len() {
            return Err(Error::InvalidSize);
        }
        converted?;
        bytes.copy_from_slice(encoded);
        Ok(())
    }
}

impl Element {
    /// Convert between little endian and the supplied byte order.
    pub fn reorder(&mut self, order: ByteOrder) {
        if order == ByteOrder::Big {
            self.bytes_mut().reverse();
        }
    }

    /// `RawBytesToNumeric` on exactly one element.
    pub fn decode(mut self, order: ByteOrder) -> Numeric {
        self.reorder(order);
        let value = match self {
            Self::Int8(bytes) => f64::from(i8::from_le_bytes(bytes)),
            Self::Uint8(bytes) | Self::Uint8Clamped(bytes) => f64::from(u8::from_le_bytes(bytes)),
            Self::Int16(bytes) => f64::from(i16::from_le_bytes(bytes)),
            Self::Uint16(bytes) => f64::from(u16::from_le_bytes(bytes)),
            Self::Int32(bytes) => f64::from(i32::from_le_bytes(bytes)),
            Self::Uint32(bytes) => f64::from(u32::from_le_bytes(bytes)),
            Self::Float16(bytes) => decode_half(u16::from_le_bytes(bytes)),
            Self::Float32(bytes) => decode_single(u32::from_le_bytes(bytes)),
            Self::Float64(bytes) => canonicalize(f64::from_le_bytes(bytes)),
            Self::BigInt64(bytes) => return Numeric::BigInt64(i64::from_le_bytes(bytes)),
            Self::BigUint64(bytes) => return Numeric::BigUint64(u64::from_le_bytes(bytes)),
        };
        Numeric::Number(value)
    }

    /// Check a dynamic value before writing the little-endian bytes.
    pub const fn set(&mut self, value: Numeric) -> Result<(), Error> {
        match (self.input(), value) {
            (Input::Number(slot), Numeric::Number(n)) => slot.set(n),
            (Input::BigInt(slot), Numeric::BigInt64(n)) => slot.set(n.cast_unsigned()),
            (Input::BigInt(slot), Numeric::BigUint64(n)) => slot.set(n),
            (Input::Number(_), Numeric::BigInt64(_) | Numeric::BigUint64(_))
            | (Input::BigInt(_), Numeric::Number(_)) => return Err(Error::TypeMismatch),
        }
        Ok(())
    }

    /// Select the required coercion before `NumericToRawBytes`.
    pub const fn input(&mut self) -> Input<'_> {
        Input::Number(NumberSlot(match self {
            Self::Int8(bytes) | Self::Uint8(bytes) => Encoding::Byte(bytes),
            Self::Uint8Clamped(bytes) => Encoding::Clamped(bytes),
            Self::Int16(bytes) | Self::Uint16(bytes) => Encoding::Short(bytes),
            Self::Int32(bytes) | Self::Uint32(bytes) => Encoding::Word(bytes),
            Self::Float16(bytes) => Encoding::Half(bytes),
            Self::Float32(bytes) => Encoding::Single(bytes),
            Self::Float64(bytes) => Encoding::Double(bytes),
            Self::BigInt64(bytes) | Self::BigUint64(bytes) => {
                return Input::BigInt(BigIntSlot(bytes));
            }
        }))
    }
}

/// Both inputs write little-endian bytes. Apply `Element::reorder`
/// after coercion when the requested byte order is dynamic.
pub enum Input<'a> {
    Number(NumberSlot<'a>),
    BigInt(BigIntSlot<'a>),
}

pub struct NumberSlot<'a>(Encoding<'a>);

impl NumberSlot<'_> {
    pub const fn set(self, value: f64) {
        match self.0 {
            Encoding::Byte(bytes) => {
                let [lo, ..] = to_uint32(value).to_le_bytes();
                *bytes = [lo];
            }
            Encoding::Clamped(bytes) => *bytes = [to_uint8_clamp(value)],
            Encoding::Short(bytes) => *bytes = to_uint16(value).to_le_bytes(),
            Encoding::Word(bytes) => *bytes = to_uint32(value).to_le_bytes(),
            Encoding::Half(bytes) => *bytes = encode_half(value).to_le_bytes(),
            Encoding::Single(bytes) => *bytes = encode_single(value).to_le_bytes(),
            Encoding::Double(bytes) => *bytes = canonicalize(value).to_le_bytes(),
        }
    }
}

enum Encoding<'a> {
    Byte(&'a mut [u8; size_of::<u8>()]),
    Clamped(&'a mut [u8; size_of::<u8>()]),
    Short(&'a mut [u8; size_of::<u16>()]),
    Word(&'a mut [u8; size_of::<u32>()]),
    Half(&'a mut [u8; size_of::<u16>()]),
    Single(&'a mut [u8; size_of::<u32>()]),
    Double(&'a mut [u8; size_of::<u64>()]),
}

/// A signed or unsigned `BigInt` reduced modulo 2^64.
/// Checked by `//tests/suites/binary:binary_clients`.
pub struct BigIntSlot<'a>(&'a mut [u8; size_of::<u64>()]);

impl BigIntSlot<'_> {
    pub const fn set(self, bits: u64) {
        *self.0 = bits.to_le_bytes();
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
    decode_half(encode_half(value))
}

/// `Math.fround` after `ToNumber`.
pub fn fround(value: f64) -> f64 {
    decode_single(encode_single(value))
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
