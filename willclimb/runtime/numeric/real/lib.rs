//! WebAssembly scalar and lane arithmetic. Numeric NaNs are canonical.
//! Bit operations preserve all payload bits, including signaling NaNs.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;

use climb_float::{SINGLE, low_word};
use willclimb_value::Trap;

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
            Self::Single => 1 << 31,
            Self::Double => 1 << 63,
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
    pub fn convert(self, bits: u64, signed: bool) -> u64 {
        let negative = signed && bits.cast_signed() < 0;
        let mut magnitude = if negative { bits.wrapping_neg() } else { bits };
        if matches!(self, Self::Single) && magnitude >= 1 << 53 {
            let discarded = magnitude & 0xfff;
            magnitude &= !0xfff;
            if discarded != 0 {
                magnitude |= 1 << 12;
            }
        }
        let value = if magnitude.cast_signed() >= 0 {
            climb_float::from_int64(magnitude.cast_signed())
        } else {
            f64::from(low_word(magnitude >> 32)) * 4_294_967_296.0 + f64::from(low_word(magnitude))
        };
        self.encode(if negative { -value } else { value })
    }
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
    pub fn trunc(self, x: f64, saturating: bool) -> Result<u64, Trap> {
        let (lower, upper, min, max) = match self {
            Self::I32 => (-2_147_483_648.0, 2_147_483_648.0, 1 << 31, (1 << 31) - 1),
            Self::U32 => (0.0, 4_294_967_296.0, 0, (1 << 32) - 1),
            Self::I64 => (
                -9_223_372_036_854_775_808.0,
                9_223_372_036_854_775_808.0,
                1 << 63,
                (1 << 63) - 1,
            ),
            Self::U64 => (0.0, 18_446_744_073_709_551_616.0, 0, u64::MAX),
        };
        let x = climb_float::trunc(x);
        if x.is_nan() {
            if saturating {
                Ok(0)
            } else {
                Err(Trap::InvalidConversion)
            }
        } else if x < lower {
            if saturating {
                Ok(min)
            } else {
                Err(Trap::IntegerOverflow)
            }
        } else if x >= upper {
            if saturating {
                Ok(max)
            } else {
                Err(Trap::IntegerOverflow)
            }
        } else {
            Ok(climb_float::to_int64(x).cast_unsigned())
        }
    }
}

pub fn compare(op: u32, a: f64, b: f64) -> Result<bool, Trap> {
    let order = a.partial_cmp(&b);
    Ok(match op {
        0 => order == Some(Ordering::Equal),
        1 => order != Some(Ordering::Equal),
        2 => a < b,
        3 => a > b,
        4 => a <= b,
        5 => a >= b,
        _ => return Err(Trap::InvalidState),
    })
}
