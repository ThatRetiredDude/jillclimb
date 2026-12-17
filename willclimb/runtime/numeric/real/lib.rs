//! WebAssembly scalar and lane arithmetic. Numeric NaNs are canonical.
//! Bit operations preserve all payload bits, including signaling NaNs.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

use climb_float::{SINGLE, low_word};
use willclimb_opcode::{self as op, Opcode};
use willclimb_value::Trap;

const U32_LIMIT: f64 = 4_294_967_296.0;
const U64_LIMIT: f64 = U32_LIMIT * U32_LIMIT;
const I32_LIMIT: f64 = U32_LIMIT / 2.0;
const I64_LIMIT: f64 = U64_LIMIT / 2.0;

#[derive(Clone, Copy)]
pub enum Float {
    Single,
    Double,
}

impl Float {
    pub fn decode(self, bits: u64) -> f64 {
        match self {
            Self::Single => f64::from(f32::from_bits(low_word(bits))),
            Self::Double => f64::from_bits(bits),
        }
    }

    pub fn encode(self, x: f64) -> u64 {
        match self {
            Self::Single => u64::from(SINGLE.encode(x)),
            Self::Double => {
                if x.is_nan() {
                    f64::NAN.to_bits()
                } else {
                    x.to_bits()
                }
            }
        }
    }

    const fn sign_bit(self) -> u64 {
        match self {
            Self::Single => 1 << (u32::BITS - 1),
            Self::Double => 1 << (u64::BITS - 1),
        }
    }

    /// Binary32 inputs widen exactly. For their square roots, even the
    /// square of a binary32 rounding midpoint needs at most 50 bits, so
    /// a binary64 root cannot round across such a midpoint.
    pub fn unary(self, op: Unary, bits: u64) -> u64 {
        let x = self.decode(bits);
        let result = match op {
            Unary::Abs => return bits & !self.sign_bit(),
            Unary::Neg => return bits ^ self.sign_bit(),
            Unary::Ceil => climb_float::ceil(x),
            Unary::Floor => climb_float::floor(x),
            Unary::Trunc => climb_float::trunc(x),
            Unary::Nearest => climb_float::nearest(x),
            Unary::Sqrt => climb_float::sqrt(x),
        };
        self.encode(result)
    }

    pub fn binary(self, op: Binary, left: u64, right: u64) -> u64 {
        let x = self.decode(left);
        let y = self.decode(right);
        let arithmetic = match op {
            Binary::CopySign => return (left & !self.sign_bit()) | (right & self.sign_bit()),
            Binary::PMin => return if y < x { right } else { left },
            Binary::PMax => return if x < y { right } else { left },
            Binary::Min | Binary::Max => {
                if x.is_nan() || y.is_nan() {
                    return self.encode(f64::NAN);
                }
                // total_cmp orders negative zero before positive zero.
                let smaller = x.total_cmp(&y).is_lt();
                return if smaller == matches!(op, Binary::Min) {
                    left
                } else {
                    right
                };
            }
            Binary::Add => Arithmetic::Add,
            Binary::Sub => Arithmetic::Sub,
            Binary::Mul => Arithmetic::Mul,
            Binary::Div => Arithmetic::Div,
        };
        match self {
            Self::Single => {
                let a = f32::from_bits(low_word(left));
                let b = f32::from_bits(low_word(right));
                let result = match arithmetic {
                    Arithmetic::Add => a + b,
                    Arithmetic::Sub => a - b,
                    Arithmetic::Mul => a * b,
                    Arithmetic::Div => a / b,
                };
                u64::from(if result.is_nan() {
                    f32::NAN.to_bits()
                } else {
                    result.to_bits()
                })
            }
            Self::Double => self.encode(match arithmetic {
                Arithmetic::Add => x + y,
                Arithmetic::Sub => x - y,
                Arithmetic::Mul => x * y,
                Arithmetic::Div => x / y,
            }),
        }
    }

    /// Convert the exact integer, rounding only once. For binary32, force
    /// an odd low bit in an inexact intermediate instead of rounding the
    /// binary64 result to a possible binary32 midpoint.
    pub fn convert(self, bits: u64, signedness: Signedness) -> u64 {
        // Keep one bit less than binary64 precision so even the widest
        // integer has an exactly representable odd intermediate.
        const ODD_BIT: u64 = 1 << (u64::BITS - f64::MANTISSA_DIGITS + 1);
        const DISCARDED: u64 = ODD_BIT - 1;

        let negative = matches!(signedness, Signedness::Signed) && bits.cast_signed() < 0;
        let mut magnitude = if negative { bits.wrapping_neg() } else { bits };
        if matches!(self, Self::Single) && magnitude >= 1 << f64::MANTISSA_DIGITS {
            let discarded = magnitude & DISCARDED;
            magnitude &= !DISCARDED;
            if discarded != 0 {
                magnitude |= ODD_BIT;
            }
        }
        let value = if magnitude.cast_signed() >= 0 {
            climb_float::from_int64(magnitude.cast_signed())
        } else {
            f64::from(low_word(magnitude >> u32::BITS)) * U32_LIMIT + f64::from(low_word(magnitude))
        };
        self.encode(if negative { -value } else { value })
    }
}

#[derive(Clone, Copy)]
pub enum Signedness {
    Signed,
    Unsigned,
}

#[derive(Clone, Copy)]
pub enum Unary {
    Abs,
    Neg,
    Ceil,
    Floor,
    Trunc,
    Nearest,
    Sqrt,
}

#[derive(Clone, Copy)]
pub enum Binary {
    Add,
    Sub,
    Mul,
    Div,
    Min,
    Max,
    CopySign,
    PMin,
    PMax,
}

enum Arithmetic {
    Add,
    Sub,
    Mul,
    Div,
}

#[derive(Clone, Copy)]
pub enum Integer {
    I32,
    U32,
    I64,
    U64,
}

impl Integer {
    /// Check the range *after* truncation, with an exclusive upper
    /// bound since neither 64-bit maximum is representable in binary64.
    pub fn trunc(self, x: f64, overflow: Overflow) -> Result<u64, Trap> {
        let (lower, upper, min, max) = match self {
            Self::I32 => (
                -I32_LIMIT,
                I32_LIMIT,
                u64::from(i32::MIN.cast_unsigned()),
                u64::from(i32::MAX.cast_unsigned()),
            ),
            Self::U32 => (0.0, U32_LIMIT, 0, u64::from(u32::MAX)),
            Self::I64 => (
                -I64_LIMIT,
                I64_LIMIT,
                i64::MIN.cast_unsigned(),
                i64::MAX.cast_unsigned(),
            ),
            Self::U64 => (0.0, U64_LIMIT, 0, u64::MAX),
        };
        let x = climb_float::trunc(x);
        let (error, saturated) = if x.is_nan() {
            (Trap::InvalidConversion, 0)
        } else if x < lower {
            (Trap::IntegerOverflow, min)
        } else if x >= upper {
            (Trap::IntegerOverflow, max)
        } else {
            return Ok(climb_float::to_int64(x).cast_unsigned());
        };
        match overflow {
            Overflow::Trap => Err(error),
            Overflow::Saturate => Ok(saturated),
        }
    }
}

/// Truncation policy for out-of-range results and NaN.
#[derive(Clone, Copy)]
pub enum Overflow {
    Trap,
    Saturate,
}

pub fn compare(op: Opcode, a: f64, b: f64) -> Result<bool, Trap> {
    let order = a.partial_cmp(&b);
    Ok(match op {
        op::F32_EQ | op::F64_EQ | op::F32X4_EQ | op::F64X2_EQ => order == Some(Ordering::Equal),
        op::F32_NE | op::F64_NE | op::F32X4_NE | op::F64X2_NE => order != Some(Ordering::Equal),
        op::F32_LT | op::F64_LT | op::F32X4_LT | op::F64X2_LT => a < b,
        op::F32_GT | op::F64_GT | op::F32X4_GT | op::F64X2_GT => a > b,
        op::F32_LE | op::F64_LE | op::F32X4_LE | op::F64X2_LE => a <= b,
        op::F32_GE | op::F64_GE | op::F32X4_GE | op::F64X2_GE => a >= b,
        _ => return Err(Trap::InvalidState),
    })
}
