//! WebAssembly scalar and lane arithmetic. Numeric NaNs are canonical.
//! Bit operations preserve all payload bits, including signaling NaNs.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::{encode_single, low_word};
use willclimb_value::Trap;

macro_rules! destinations {
    ($($ty:ty),*) => {$(
        impl Destination for $ty {
            const MIN: Self = <$ty>::MIN;
            const MAX: Self = <$ty>::MAX;
        }
    )*};
}

const U32_LIMIT: f64 = 4_294_967_296.0;
// Exclusive magnitude bound for all destinations accepted by Wasm.
const U64_LIMIT: f64 = U32_LIMIT * U32_LIMIT;

/// Convert directly to the requested core integer before reinterpreting
/// unsigned results for the operand stack.
pub trait Truncate: Sized {
    fn trunc(x: f64) -> Result<Self, Trap>;
    fn trunc_sat(x: f64) -> Self;
}

impl<T: Destination> Truncate for T {
    fn trunc(x: f64) -> Result<Self, Trap> {
        Truncated::new(x).trapping()
    }

    fn trunc_sat(x: f64) -> Self {
        Truncated::new(x).saturating()
    }
}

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
            Self::Single => u64::from(encode_single(x)),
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

    // Sign instructions operate on the encoding. Widening even a discarded
    // operand can raise a host exception for a signaling NaN or subnormal.
    pub const fn abs(self, bits: u64) -> u64 {
        bits & !self.sign_bit()
    }

    pub const fn neg(self, bits: u64) -> u64 {
        bits ^ self.sign_bit()
    }

    pub const fn copysign(self, magnitude: u64, sign: u64) -> u64 {
        self.abs(magnitude) | (sign & self.sign_bit())
    }

    /// Binary32 inputs widen exactly. For their square roots, even the
    /// square of a binary32 rounding midpoint needs at most 50 bits, so
    /// a binary64 root cannot round across such a midpoint.
    pub fn unary(self, op: Unary, bits: u64) -> u64 {
        let x = self.decode(bits);
        let result = match op {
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
    pub fn convert(self, input: ExactInteger) -> u64 {
        // Keep one bit less than binary64 precision so even the widest
        // integer has an exactly representable odd intermediate.
        const ODD_BIT: u64 = 1 << (u64::BITS - f64::MANTISSA_DIGITS + 1);
        const DISCARDED: u64 = ODD_BIT - 1;

        let (negative, mut magnitude) = match input {
            ExactInteger::I32(n) => (n < 0, u64::from(n.unsigned_abs())),
            ExactInteger::U32(n) => (false, u64::from(n)),
            ExactInteger::I64(n) => (n < 0, n.unsigned_abs()),
            ExactInteger::U64(n) => (false, n),
        };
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

trait Destination: TryFrom<i128> + Default {
    const MIN: Self;
    const MAX: Self;
}

destinations!(i32, u32, i64, u64);

/// Carry both representable values and saturation bounds at the destination
/// width and signedness.
enum Truncated<T> {
    Value(T),
    Overflow(T),
    Nan,
}

impl<T: Destination> Truncated<T> {
    /// Recover the exact truncated integer before narrowing. The magnitude
    /// check rules out wrap in `to_int64` and also catches infinity.
    fn new(x: f64) -> Self {
        if x.is_nan() {
            return Self::Nan;
        }
        let magnitude = x.abs();
        if magnitude < U64_LIMIT {
            let n = i128::from(climb_float::to_int64(magnitude).cast_unsigned());
            let exact = if x.is_sign_negative() {
                n.wrapping_neg()
            } else {
                n
            };
            if let Ok(result) = T::try_from(exact) {
                return Self::Value(result);
            }
        }
        Self::Overflow(if x.is_sign_negative() { T::MIN } else { T::MAX })
    }

    fn trapping(self) -> Result<T, Trap> {
        match self {
            Self::Value(bits) => Ok(bits),
            Self::Overflow(_) => Err(Trap::IntegerOverflow),
            Self::Nan => Err(Trap::InvalidConversion),
        }
    }

    fn saturating(self) -> T {
        match self {
            Self::Value(bits) | Self::Overflow(bits) => bits,
            Self::Nan => T::default(),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Unary {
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
    PMin,
    PMax,
}

enum Arithmetic {
    Add,
    Sub,
    Mul,
    Div,
}

/// Keep the signedness of an integer attached to its exact value through
/// conversion. In particular, an unsigned word must widen to u64.
#[derive(Clone, Copy)]
pub enum ExactInteger {
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
}

#[derive(Clone, Copy)]
pub enum Comparison {
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
}

impl Comparison {
    /// Unordered operands (NaNs) satisfy only inequality.
    pub fn test<T>(self, a: T, b: T) -> bool
    where
        T: Copy + PartialOrd,
    {
        match self {
            Self::Eq => a == b,
            Self::Ne => a != b,
            Self::Lt => a < b,
            Self::Gt => a > b,
            Self::Le => a <= b,
            Self::Ge => a >= b,
        }
    }
}
