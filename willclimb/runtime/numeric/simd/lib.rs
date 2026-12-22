//! Portable WebAssembly Core SIMD. Each relaxed operation chooses a
//! deterministic result independently of the host's instruction set.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::low_word;
use willclimb_lane::Width::{Byte, Double, Half, Word};
use willclimb_lane::{Lane, LaneIndex, Pair, Width, word_bytes};
use willclimb_opcode::{self as op, LaneOp, LaneShape, Opcode};
use willclimb_real::Signedness::{Signed, Unsigned};
use willclimb_real::{Binary, Float, Signedness, Truncate, Unary};
use willclimb_value::{Trap, Value};

#[derive(Clone, Copy)]
enum Shift {
    Left,
    Right(Signedness),
}

enum Widen {
    ExtendLow,
    ExtendHigh,
    MultiplyLow,
    MultiplyHigh,
}

/// Wasm numbers lanes from the low byte of the little-endian bit string.
#[derive(Clone, Copy)]
struct Vector(u128);

impl Vector {
    fn from(value: Value) -> Result<Self, Trap> {
        Ok(Self(u128::from_le_bytes(value.v128()?)))
    }

    const fn value(self) -> Value {
        Value::V128(self.0.to_le_bytes())
    }

    const fn get(self, lane: Lane) -> u64 {
        let bits = self.0.unbounded_shr(lane.shift());
        let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = bits.to_le_bytes();
        u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]) & lane.width().mask()
    }

    const fn signed(self, lane: Lane) -> i64 {
        lane.width().signed(self.get(lane))
    }

    const fn extended(self, lane: Lane, signedness: Signedness) -> u64 {
        match signedness {
            Signed => self.signed(lane).cast_unsigned(),
            Unsigned => self.get(lane),
        }
    }

    fn insert(&mut self, lane: Lane, bits: u64) {
        let shift = lane.shift();
        let mask = u128::from(lane.width().mask()).unbounded_shl(shift);
        self.0 = (self.0 & !mask) | (u128::from(bits).unbounded_shl(shift) & mask);
    }

    fn swizzle(self, indices: Self) -> Value {
        let bytes = self.0.to_le_bytes();
        Value::V128(
            indices
                .0
                .to_le_bytes()
                .map(|i| bytes.get(usize::from(i)).copied().unwrap_or(0)),
        )
    }

    fn shuffle(self, other: Self, mut indices: [u8; size_of::<u128>()]) -> Result<Value, Trap> {
        let left = self.0.to_le_bytes();
        let right = other.0.to_le_bytes();
        for i in &mut indices {
            let index = usize::from(*i);
            let byte = if index < left.len() {
                left.get(index)
            } else {
                right.get(index.wrapping_sub(left.len()))
            };
            *i = *byte.ok_or(Trap::InvalidState)?;
        }
        Ok(Value::V128(indices))
    }
}

/// Intermediate saturated sums and rounded averages fit in a host word.
#[derive(Clone, Copy)]
enum Subword {
    Byte,
    Half,
}

#[derive(Clone, Copy)]
enum IntegerBinary {
    Q15,
    Add(Width),
    Sub(Width),
    Mul(Width),
    Min(Width, Signedness),
    Max(Width, Signedness),
    AddSat(Subword, Signedness),
    SubSat(Subword, Signedness),
    Average(Subword),
}

impl IntegerBinary {
    const fn decode(op: Opcode) -> Option<Self> {
        Some(match op {
            op::I16X8_Q15MULR_SAT_S => Self::Q15,
            op::I8X16_ADD => Self::Add(Byte),
            op::I16X8_ADD => Self::Add(Half),
            op::I32X4_ADD => Self::Add(Word),
            op::I64X2_ADD => Self::Add(Double),
            op::I8X16_SUB => Self::Sub(Byte),
            op::I16X8_SUB => Self::Sub(Half),
            op::I32X4_SUB => Self::Sub(Word),
            op::I64X2_SUB => Self::Sub(Double),
            op::I16X8_MUL => Self::Mul(Half),
            op::I32X4_MUL => Self::Mul(Word),
            op::I64X2_MUL => Self::Mul(Double),
            op::I8X16_ADD_SAT_S => Self::AddSat(Subword::Byte, Signed),
            op::I16X8_ADD_SAT_S => Self::AddSat(Subword::Half, Signed),
            op::I8X16_ADD_SAT_U => Self::AddSat(Subword::Byte, Unsigned),
            op::I16X8_ADD_SAT_U => Self::AddSat(Subword::Half, Unsigned),
            op::I8X16_SUB_SAT_S => Self::SubSat(Subword::Byte, Signed),
            op::I16X8_SUB_SAT_S => Self::SubSat(Subword::Half, Signed),
            op::I8X16_SUB_SAT_U => Self::SubSat(Subword::Byte, Unsigned),
            op::I16X8_SUB_SAT_U => Self::SubSat(Subword::Half, Unsigned),
            op::I8X16_MIN_S => Self::Min(Byte, Signed),
            op::I16X8_MIN_S => Self::Min(Half, Signed),
            op::I32X4_MIN_S => Self::Min(Word, Signed),
            op::I8X16_MIN_U => Self::Min(Byte, Unsigned),
            op::I16X8_MIN_U => Self::Min(Half, Unsigned),
            op::I32X4_MIN_U => Self::Min(Word, Unsigned),
            op::I8X16_MAX_S => Self::Max(Byte, Signed),
            op::I16X8_MAX_S => Self::Max(Half, Signed),
            op::I32X4_MAX_S => Self::Max(Word, Signed),
            op::I8X16_MAX_U => Self::Max(Byte, Unsigned),
            op::I16X8_MAX_U => Self::Max(Half, Unsigned),
            op::I32X4_MAX_U => Self::Max(Word, Unsigned),
            op::I8X16_AVGR_U => Self::Average(Subword::Byte),
            op::I16X8_AVGR_U => Self::Average(Subword::Half),
            _ => return None,
        })
    }

    const fn width(self) -> Width {
        match self {
            Self::Q15 => Half,
            Self::Add(width)
            | Self::Sub(width)
            | Self::Mul(width)
            | Self::Min(width, _)
            | Self::Max(width, _) => width,
            Self::AddSat(width, _) | Self::SubSat(width, _) | Self::Average(width) => match width {
                Subword::Byte => Byte,
                Subword::Half => Half,
            },
        }
    }

    fn apply(self, left: Vector, right: Vector) -> Value {
        let width = self.width();
        map(width, |i| {
            let x = left.get(i);
            let y = right.get(i);
            let a = width.signed(x);
            let b = width.signed(y);
            match self {
                Self::Q15 => {
                    const FRACTION_BITS: u32 = i16::BITS - 1;
                    const ROUND_BIAS: i64 = 1 << (FRACTION_BITS - 1);
                    let rounded = a.wrapping_mul(b).wrapping_add(ROUND_BIAS) >> FRACTION_BITS;
                    width.saturate(rounded, Signed)
                }
                Self::Add(_) => x.wrapping_add(y),
                Self::Sub(_) => x.wrapping_sub(y),
                Self::Mul(_) => x.wrapping_mul(y),
                Self::Min(_, Signed) => a.min(b).cast_unsigned(),
                Self::Min(_, Unsigned) => x.min(y),
                Self::Max(_, Signed) => a.max(b).cast_unsigned(),
                Self::Max(_, Unsigned) => x.max(y),
                Self::AddSat(_, Signed) => width.saturate(a.wrapping_add(b), Signed),
                Self::AddSat(_, Unsigned) => x.wrapping_add(y).min(width.mask()),
                Self::SubSat(_, Signed) => width.saturate(a.wrapping_sub(b), Signed),
                Self::SubSat(_, Unsigned) => x.saturating_sub(y),
                Self::Average(_) => x.wrapping_add(y).wrapping_add(1) >> 1,
            }
        })
    }
}

pub fn execute(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    // These relaxed instructions permit the ordinary SIMD result.
    let op = match op {
        op::I8X16_RELAXED_SWIZZLE => op::I8X16_SWIZZLE,
        op::I32X4_RELAXED_TRUNC_F32X4_S => op::I32X4_TRUNC_SAT_F32X4_S,
        op::I32X4_RELAXED_TRUNC_F32X4_U => op::I32X4_TRUNC_SAT_F32X4_U,
        op::I32X4_RELAXED_TRUNC_F64X2_S_ZERO => op::I32X4_TRUNC_SAT_F64X2_S_ZERO,
        op::I32X4_RELAXED_TRUNC_F64X2_U_ZERO => op::I32X4_TRUNC_SAT_F64X2_U_ZERO,
        op::I8X16_RELAXED_LANESELECT
        | op::I16X8_RELAXED_LANESELECT
        | op::I32X4_RELAXED_LANESELECT
        | op::I64X2_RELAXED_LANESELECT => op::V128_BITSELECT,
        op::F32X4_RELAXED_MIN => op::F32X4_MIN,
        op::F32X4_RELAXED_MAX => op::F32X4_MAX,
        op::F64X2_RELAXED_MIN => op::F64X2_MIN,
        op::F64X2_RELAXED_MAX => op::F64X2_MAX,
        op::I16X8_RELAXED_Q15MULR_S => op::I16X8_Q15MULR_SAT_S,
        _ => op,
    };
    match op {
        op::I8X16_SWIZZLE => {
            let b = Vector::from(pop()?)?;
            Ok(Vector::from(pop()?)?.swizzle(b))
        }
        op::I8X16_SPLAT => splat(LaneShape::I8, pop()?),
        op::I16X8_SPLAT => splat(LaneShape::I16, pop()?),
        op::I32X4_SPLAT => splat(LaneShape::I32, pop()?),
        op::I64X2_SPLAT => splat(LaneShape::I64, pop()?),
        op::F32X4_SPLAT => splat(LaneShape::F32, pop()?),
        op::F64X2_SPLAT => splat(LaneShape::F64, pop()?),
        _ if op.between(op::I8X16_EQ, op::F64X2_GE) || op.between(op::I64X2_EQ, op::I64X2_GE_S) => {
            let b = Vector::from(pop()?)?;
            compare_lanes(op, Vector::from(pop()?)?, b)
        }
        _ if op.between(op::V128_NOT, op::V128_ANY_TRUE) => bitwise(op, pop),
        _ if op.between(op::F32X4_DEMOTE_F64X2_ZERO, op::F64X2_PROMOTE_LOW_F32X4)
            || op.between(op::I32X4_TRUNC_SAT_F32X4_S, op::F64X2_CONVERT_LOW_I32X4_U) =>
        {
            convert(op, Vector::from(pop()?)?)
        }
        _ if op.between(op::F32X4_CEIL, op::F32X4_NEAREST)
            || matches!(
                op,
                op::F64X2_CEIL | op::F64X2_FLOOR | op::F64X2_TRUNC | op::F64X2_NEAREST
            )
            || op.between(op::F32X4_ABS, op::F64X2_PMAX)
            || op.between(op::F32X4_RELAXED_MADD, op::F64X2_RELAXED_NMADD) =>
        {
            float(op, pop)
        }
        op::I8X16_NARROW_I16X8_S
        | op::I8X16_NARROW_I16X8_U
        | op::I16X8_NARROW_I32X4_S
        | op::I16X8_NARROW_I32X4_U => {
            let b = Vector::from(pop()?)?;
            narrow(op, Vector::from(pop()?)?, b)
        }
        _ if op.between(
            op::I16X8_EXTADD_PAIRWISE_I8X16_S,
            op::I32X4_EXTADD_PAIRWISE_I16X8_U,
        ) =>
        {
            pairwise(op, Vector::from(pop()?)?)
        }
        _ if op.between(op::I16X8_EXTEND_LOW_I8X16_S, op::I16X8_EXTEND_HIGH_I8X16_U)
            || op.between(op::I32X4_EXTEND_LOW_I16X8_S, op::I32X4_EXTEND_HIGH_I16X8_U)
            || op.between(op::I64X2_EXTEND_LOW_I32X4_S, op::I64X2_EXTEND_HIGH_I32X4_U)
            || op.between(op::I16X8_EXTMUL_LOW_I8X16_S, op::I16X8_EXTMUL_HIGH_I8X16_U)
            || op.between(op::I32X4_EXTMUL_LOW_I16X8_S, op::I32X4_EXTMUL_HIGH_I16X8_U)
            || op.between(op::I64X2_EXTMUL_LOW_I32X4_S, op::I64X2_EXTMUL_HIGH_I32X4_U) =>
        {
            extend(op, pop)
        }
        op::I32X4_DOT_I16X8_S
        | op::I16X8_RELAXED_DOT_I8X16_I7X16_S
        | op::I32X4_RELAXED_DOT_I8X16_I7X16_ADD_S => dot(op, pop),
        _ if op.between(op::I8X16_ABS, op::I64X2_MUL) => integer(op, pop),
        _ => Err(Trap::InvalidState),
    }
}

pub fn shuffle(
    mask: [u8; size_of::<u128>()],
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Value, Trap> {
    let b = Vector::from(pop()?)?;
    Vector::from(pop()?)?.shuffle(b, mask)
}

pub fn lane(
    operation: LaneOp,
    index: LaneIndex,
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Value, Trap> {
    let lane = lane_width(operation.shape()).lane(index)?;
    match operation {
        LaneOp::Replace(shape) => {
            let bits = scalar_bits(shape, pop()?)?;
            let mut vector = Vector::from(pop()?)?;
            vector.insert(lane, bits);
            Ok(vector.value())
        }
        LaneOp::Extract(shape) => {
            let vector = Vector::from(pop()?)?;
            Ok(match shape {
                LaneShape::I8 | LaneShape::I16 | LaneShape::I32 => {
                    Value::I32(low_word(vector.signed(lane).cast_unsigned()).cast_signed())
                }
                LaneShape::I64 => Value::I64(vector.signed(lane)),
                LaneShape::F32 => Value::F32(low_word(vector.get(lane))),
                LaneShape::F64 => Value::F64(vector.get(lane)),
            })
        }
        LaneOp::ExtractI8Unsigned | LaneOp::ExtractI16Unsigned => {
            let bits = Vector::from(pop()?)?.get(lane);
            Ok(Value::I32(low_word(bits).cast_signed()))
        }
    }
}

fn splat(shape: LaneShape, value: Value) -> Result<Value, Trap> {
    let bits = scalar_bits(shape, value)?;
    Ok(map(lane_width(shape), |_| bits))
}

const fn lane_width(shape: LaneShape) -> Width {
    match shape {
        LaneShape::I8 => Byte,
        LaneShape::I16 => Half,
        LaneShape::I32 | LaneShape::F32 => Word,
        LaneShape::I64 | LaneShape::F64 => Double,
    }
}

fn scalar_bits(shape: LaneShape, value: Value) -> Result<u64, Trap> {
    Ok(match shape {
        LaneShape::I8 | LaneShape::I16 | LaneShape::I32 => u64::from(value.i32()?.cast_unsigned()),
        LaneShape::I64 => value.i64()?.cast_unsigned(),
        LaneShape::F32 => u64::from(value.f32()?.to_bits()),
        LaneShape::F64 => value.f64()?.to_bits(),
    })
}

fn compare_lanes(op: Opcode, a: Vector, b: Vector) -> Result<Value, Trap> {
    use LaneComparison::Int;
    use willclimb_real::Comparison::{Eq, Ge, Gt, Le, Lt, Ne};
    enum LaneComparison {
        Int(Width, Signedness),
        Float(Float),
    }

    let (shape, test) = match op {
        op::I8X16_EQ => (Int(Byte, Signed), Eq),
        op::I8X16_NE => (Int(Byte, Signed), Ne),
        op::I8X16_LT_S => (Int(Byte, Signed), Lt),
        op::I8X16_LT_U => (Int(Byte, Unsigned), Lt),
        op::I8X16_GT_S => (Int(Byte, Signed), Gt),
        op::I8X16_GT_U => (Int(Byte, Unsigned), Gt),
        op::I8X16_LE_S => (Int(Byte, Signed), Le),
        op::I8X16_LE_U => (Int(Byte, Unsigned), Le),
        op::I8X16_GE_S => (Int(Byte, Signed), Ge),
        op::I8X16_GE_U => (Int(Byte, Unsigned), Ge),
        op::I16X8_EQ => (Int(Half, Signed), Eq),
        op::I16X8_NE => (Int(Half, Signed), Ne),
        op::I16X8_LT_S => (Int(Half, Signed), Lt),
        op::I16X8_LT_U => (Int(Half, Unsigned), Lt),
        op::I16X8_GT_S => (Int(Half, Signed), Gt),
        op::I16X8_GT_U => (Int(Half, Unsigned), Gt),
        op::I16X8_LE_S => (Int(Half, Signed), Le),
        op::I16X8_LE_U => (Int(Half, Unsigned), Le),
        op::I16X8_GE_S => (Int(Half, Signed), Ge),
        op::I16X8_GE_U => (Int(Half, Unsigned), Ge),
        op::I32X4_EQ => (Int(Word, Signed), Eq),
        op::I32X4_NE => (Int(Word, Signed), Ne),
        op::I32X4_LT_S => (Int(Word, Signed), Lt),
        op::I32X4_LT_U => (Int(Word, Unsigned), Lt),
        op::I32X4_GT_S => (Int(Word, Signed), Gt),
        op::I32X4_GT_U => (Int(Word, Unsigned), Gt),
        op::I32X4_LE_S => (Int(Word, Signed), Le),
        op::I32X4_LE_U => (Int(Word, Unsigned), Le),
        op::I32X4_GE_S => (Int(Word, Signed), Ge),
        op::I32X4_GE_U => (Int(Word, Unsigned), Ge),
        op::I64X2_EQ => (Int(Double, Signed), Eq),
        op::I64X2_NE => (Int(Double, Signed), Ne),
        op::I64X2_LT_S => (Int(Double, Signed), Lt),
        op::I64X2_GT_S => (Int(Double, Signed), Gt),
        op::I64X2_LE_S => (Int(Double, Signed), Le),
        op::I64X2_GE_S => (Int(Double, Signed), Ge),
        op::F32X4_EQ => (LaneComparison::Float(Float::Single), Eq),
        op::F32X4_NE => (LaneComparison::Float(Float::Single), Ne),
        op::F32X4_LT => (LaneComparison::Float(Float::Single), Lt),
        op::F32X4_GT => (LaneComparison::Float(Float::Single), Gt),
        op::F32X4_LE => (LaneComparison::Float(Float::Single), Le),
        op::F32X4_GE => (LaneComparison::Float(Float::Single), Ge),
        op::F64X2_EQ => (LaneComparison::Float(Float::Double), Eq),
        op::F64X2_NE => (LaneComparison::Float(Float::Double), Ne),
        op::F64X2_LT => (LaneComparison::Float(Float::Double), Lt),
        op::F64X2_GT => (LaneComparison::Float(Float::Double), Gt),
        op::F64X2_LE => (LaneComparison::Float(Float::Double), Le),
        op::F64X2_GE => (LaneComparison::Float(Float::Double), Ge),
        _ => return Err(Trap::InvalidState),
    };
    let width = match shape {
        Int(width, _) => width,
        LaneComparison::Float(format) => Width::from(format),
    };
    Ok(map(width, |i| {
        let result = match shape {
            Int(_, Signed) => test.test(a.signed(i), b.signed(i)),
            Int(_, Unsigned) => test.test(a.get(i), b.get(i)),
            LaneComparison::Float(format) => {
                test.test(format.decode(a.get(i)), format.decode(b.get(i)))
            }
        };
        if result { u64::MAX } else { 0 }
    }))
}

fn bitwise(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    let last = Vector::from(pop()?)?.0;
    let result = match op {
        op::V128_NOT => !last,
        op::V128_AND => Vector::from(pop()?)?.0 & last,
        op::V128_ANDNOT => Vector::from(pop()?)?.0 & !last,
        op::V128_OR => Vector::from(pop()?)?.0 | last,
        op::V128_XOR => Vector::from(pop()?)?.0 ^ last,
        op::V128_BITSELECT => {
            let right = Vector::from(pop()?)?.0;
            let left = Vector::from(pop()?)?.0;
            (left & last) | (right & !last)
        }
        op::V128_ANY_TRUE => return Ok(Value::I32(i32::from(last != 0))),
        _ => return Err(Trap::InvalidState),
    };
    Ok(Vector(result).value())
}

fn integer(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    if let Some(kind) = IntegerBinary::decode(op) {
        let right = Vector::from(pop()?)?;
        return Ok(kind.apply(Vector::from(pop()?)?, right));
    }
    let width = match op {
        _ if op.between(op::I8X16_ABS, op::I8X16_AVGR_U) => Byte,
        _ if op.between(op::I16X8_ABS, op::I16X8_AVGR_U) => Half,
        _ if op.between(op::I32X4_ABS, op::I32X4_MAX_U) => Word,
        _ if op.between(op::I64X2_ABS, op::I64X2_MUL) => Double,
        _ => return Err(Trap::InvalidState),
    };
    let last = pop()?;
    let shift = match op {
        op::I8X16_SHL | op::I16X8_SHL | op::I32X4_SHL | op::I64X2_SHL => Some(Shift::Left),
        op::I8X16_SHR_S | op::I16X8_SHR_S | op::I32X4_SHR_S | op::I64X2_SHR_S => {
            Some(Shift::Right(Signed))
        }
        op::I8X16_SHR_U | op::I16X8_SHR_U | op::I32X4_SHR_U | op::I64X2_SHR_U => {
            Some(Shift::Right(Unsigned))
        }
        _ => None,
    };
    if let Some(shift) = shift {
        let distance = last.i32()?.cast_unsigned() & width.bits().wrapping_sub(1);
        let vector = Vector::from(pop()?)?;
        return Ok(map(width, |i| {
            let value = vector.get(i);
            match shift {
                Shift::Left => value.wrapping_shl(distance),
                Shift::Right(Signed) => width.signed(value).wrapping_shr(distance).cast_unsigned(),
                Shift::Right(Unsigned) => value.wrapping_shr(distance),
            }
        }));
    }
    let right = Vector::from(last)?;
    match op {
        op::I8X16_ABS | op::I16X8_ABS | op::I32X4_ABS | op::I64X2_ABS => {
            Ok(map(width, |i| right.signed(i).unsigned_abs()))
        }
        op::I8X16_NEG | op::I16X8_NEG | op::I32X4_NEG | op::I64X2_NEG => {
            Ok(map(width, |i| right.get(i).wrapping_neg()))
        }
        op::I8X16_POPCNT => Ok(map(width, |i| u64::from(right.get(i).count_ones()))),
        op::I8X16_ALL_TRUE | op::I16X8_ALL_TRUE | op::I32X4_ALL_TRUE | op::I64X2_ALL_TRUE => Ok(
            Value::I32(i32::from(width.indices().all(|i| right.get(i) != 0))),
        ),
        op::I8X16_BITMASK | op::I16X8_BITMASK | op::I32X4_BITMASK | op::I64X2_BITMASK => {
            let mut mask = 0;
            for i in width.indices() {
                mask |= i32::from(right.signed(i) < 0).wrapping_shl(i.index());
            }
            Ok(Value::I32(mask))
        }
        _ => Err(Trap::InvalidState),
    }
}

fn narrow(op: Opcode, left: Vector, right: Vector) -> Result<Value, Trap> {
    let (pair, signedness) = match op {
        op::I8X16_NARROW_I16X8_S => (Pair::Bytes, Signed),
        op::I8X16_NARROW_I16X8_U => (Pair::Bytes, Unsigned),
        op::I16X8_NARROW_I32X4_S => (Pair::Halves, Signed),
        op::I16X8_NARROW_I32X4_U => (Pair::Halves, Unsigned),
        _ => return Err(Trap::InvalidState),
    };
    let mut result = Vector(0);
    for (wide, [low, high]) in pair.halves() {
        // The input is signed even for unsigned saturation.
        result.insert(low, low.width().saturate(left.signed(wide), signedness));
        result.insert(high, high.width().saturate(right.signed(wide), signedness));
    }
    Ok(result.value())
}

fn pairwise(op: Opcode, vector: Vector) -> Result<Value, Trap> {
    let (pair, signedness) = match op {
        op::I16X8_EXTADD_PAIRWISE_I8X16_S => (Pair::Bytes, Signed),
        op::I16X8_EXTADD_PAIRWISE_I8X16_U => (Pair::Bytes, Unsigned),
        op::I32X4_EXTADD_PAIRWISE_I16X8_S => (Pair::Halves, Signed),
        op::I32X4_EXTADD_PAIRWISE_I16X8_U => (Pair::Halves, Unsigned),
        _ => return Err(Trap::InvalidState),
    };
    let mut result = Vector(0);
    for (wide, [first, second]) in pair.adjacent() {
        let sum = vector
            .extended(first, signedness)
            .wrapping_add(vector.extended(second, signedness));
        result.insert(wide, sum);
    }
    Ok(result.value())
}

fn extend(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    use Widen::{ExtendHigh, ExtendLow, MultiplyHigh, MultiplyLow};

    let (pair, operation, signedness) = match op {
        op::I16X8_EXTEND_LOW_I8X16_S => (Pair::Bytes, ExtendLow, Signed),
        op::I16X8_EXTEND_HIGH_I8X16_S => (Pair::Bytes, ExtendHigh, Signed),
        op::I16X8_EXTEND_LOW_I8X16_U => (Pair::Bytes, ExtendLow, Unsigned),
        op::I16X8_EXTEND_HIGH_I8X16_U => (Pair::Bytes, ExtendHigh, Unsigned),
        op::I16X8_EXTMUL_LOW_I8X16_S => (Pair::Bytes, MultiplyLow, Signed),
        op::I16X8_EXTMUL_HIGH_I8X16_S => (Pair::Bytes, MultiplyHigh, Signed),
        op::I16X8_EXTMUL_LOW_I8X16_U => (Pair::Bytes, MultiplyLow, Unsigned),
        op::I16X8_EXTMUL_HIGH_I8X16_U => (Pair::Bytes, MultiplyHigh, Unsigned),
        op::I32X4_EXTEND_LOW_I16X8_S => (Pair::Halves, ExtendLow, Signed),
        op::I32X4_EXTEND_HIGH_I16X8_S => (Pair::Halves, ExtendHigh, Signed),
        op::I32X4_EXTEND_LOW_I16X8_U => (Pair::Halves, ExtendLow, Unsigned),
        op::I32X4_EXTEND_HIGH_I16X8_U => (Pair::Halves, ExtendHigh, Unsigned),
        op::I32X4_EXTMUL_LOW_I16X8_S => (Pair::Halves, MultiplyLow, Signed),
        op::I32X4_EXTMUL_HIGH_I16X8_S => (Pair::Halves, MultiplyHigh, Signed),
        op::I32X4_EXTMUL_LOW_I16X8_U => (Pair::Halves, MultiplyLow, Unsigned),
        op::I32X4_EXTMUL_HIGH_I16X8_U => (Pair::Halves, MultiplyHigh, Unsigned),
        op::I64X2_EXTEND_LOW_I32X4_S => (Pair::Words, ExtendLow, Signed),
        op::I64X2_EXTEND_HIGH_I32X4_S => (Pair::Words, ExtendHigh, Signed),
        op::I64X2_EXTEND_LOW_I32X4_U => (Pair::Words, ExtendLow, Unsigned),
        op::I64X2_EXTEND_HIGH_I32X4_U => (Pair::Words, ExtendHigh, Unsigned),
        op::I64X2_EXTMUL_LOW_I32X4_S => (Pair::Words, MultiplyLow, Signed),
        op::I64X2_EXTMUL_HIGH_I32X4_S => (Pair::Words, MultiplyHigh, Signed),
        op::I64X2_EXTMUL_LOW_I32X4_U => (Pair::Words, MultiplyLow, Unsigned),
        op::I64X2_EXTMUL_HIGH_I32X4_U => (Pair::Words, MultiplyHigh, Unsigned),
        _ => return Err(Trap::InvalidState),
    };
    let right = Vector::from(pop()?)?;
    let left = match operation {
        MultiplyLow | MultiplyHigh => Some(Vector::from(pop()?)?),
        ExtendLow | ExtendHigh => None,
    };
    let mut result = Vector(0);
    for (wide, [low, high]) in pair.halves() {
        let lane = match operation {
            ExtendLow | MultiplyLow => low,
            ExtendHigh | MultiplyHigh => high,
        };
        let mut bits = right.extended(lane, signedness);
        if let Some(left) = left {
            bits = bits.wrapping_mul(left.extended(lane, signedness));
        }
        result.insert(wide, bits);
    }
    Ok(result.value())
}

fn dot(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    // Choose signed products with wrapping additions. The add variant
    // accumulates four products at the destination width.
    enum Dot {
        Products(Pair),
        Accumulate(Vector),
    }
    let operation = match op {
        op::I32X4_DOT_I16X8_S => Dot::Products(Pair::Halves),
        op::I16X8_RELAXED_DOT_I8X16_I7X16_S => Dot::Products(Pair::Bytes),
        op::I32X4_RELAXED_DOT_I8X16_I7X16_ADD_S => Dot::Accumulate(Vector::from(pop()?)?),
        _ => return Err(Trap::InvalidState),
    };
    let right = Vector::from(pop()?)?;
    let left = Vector::from(pop()?)?;
    let product = |lane| left.signed(lane).wrapping_mul(right.signed(lane));
    let mut result = Vector(0);
    match operation {
        Dot::Accumulate(acc) => {
            for (word, bytes) in word_bytes() {
                let mut sum = acc.signed(word);
                for byte in bytes {
                    sum = sum.wrapping_add(product(byte));
                }
                result.insert(word, sum.cast_unsigned());
            }
        }
        Dot::Products(pair) => {
            for (wide, [first, second]) in pair.adjacent() {
                result.insert(
                    wide,
                    product(first).wrapping_add(product(second)).cast_unsigned(),
                );
            }
        }
    }
    Ok(result.value())
}

fn float(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    let shape = match op {
        _ if op.between(op::F32X4_CEIL, op::F32X4_NEAREST)
            || op.between(op::F32X4_ABS, op::F32X4_PMAX)
            || matches!(op, op::F32X4_RELAXED_MADD | op::F32X4_RELAXED_NMADD) =>
        {
            Float::Single
        }
        _ if matches!(
            op,
            op::F64X2_CEIL
                | op::F64X2_FLOOR
                | op::F64X2_TRUNC
                | op::F64X2_NEAREST
                | op::F64X2_RELAXED_MADD
                | op::F64X2_RELAXED_NMADD
        ) || op.between(op::F64X2_ABS, op::F64X2_PMAX) =>
        {
            Float::Double
        }
        _ => return Err(Trap::InvalidState),
    };
    let width = Width::from(shape);
    let last = Vector::from(pop()?)?;
    let unary = match op {
        op::F32X4_CEIL | op::F64X2_CEIL => Some(Unary::Ceil),
        op::F32X4_FLOOR | op::F64X2_FLOOR => Some(Unary::Floor),
        op::F32X4_TRUNC | op::F64X2_TRUNC => Some(Unary::Trunc),
        op::F32X4_NEAREST | op::F64X2_NEAREST => Some(Unary::Nearest),
        op::F32X4_ABS | op::F64X2_ABS => {
            return Ok(map(width, |i| shape.abs(last.get(i))));
        }
        op::F32X4_NEG | op::F64X2_NEG => {
            return Ok(map(width, |i| shape.neg(last.get(i))));
        }
        op::F32X4_SQRT | op::F64X2_SQRT => Some(Unary::Sqrt),
        _ => None,
    };
    if let Some(kind) = unary {
        return Ok(map(width, |i| shape.unary(kind, last.get(i))));
    }
    let left = Vector::from(pop()?)?;
    let kind = match op {
        op::F32X4_ADD | op::F64X2_ADD => Binary::Add,
        op::F32X4_SUB | op::F64X2_SUB => Binary::Sub,
        op::F32X4_MUL | op::F64X2_MUL => Binary::Mul,
        op::F32X4_DIV | op::F64X2_DIV => Binary::Div,
        op::F32X4_MIN | op::F64X2_MIN => Binary::Min,
        op::F32X4_MAX | op::F64X2_MAX => Binary::Max,
        op::F32X4_PMIN | op::F64X2_PMIN => Binary::PMin,
        op::F32X4_PMAX | op::F64X2_PMAX => Binary::PMax,
        op::F32X4_RELAXED_MADD
        | op::F32X4_RELAXED_NMADD
        | op::F64X2_RELAXED_MADD
        | op::F64X2_RELAXED_NMADD => {
            let first = Vector::from(pop()?)?;
            // The unfused result is always permitted.
            return Ok(map(width, |i| {
                let a = first.get(i);
                let a = if matches!(op, op::F32X4_RELAXED_NMADD | op::F64X2_RELAXED_NMADD) {
                    shape.neg(a)
                } else {
                    a
                };
                let product = shape.binary(Binary::Mul, a, left.get(i));
                shape.binary(Binary::Add, product, last.get(i))
            }));
        }
        _ => return Err(Trap::InvalidState),
    };
    Ok(map(width, |i| shape.binary(kind, left.get(i), last.get(i))))
}

fn convert(op: Opcode, input: Vector) -> Result<Value, Trap> {
    Ok(match op {
        op::F32X4_DEMOTE_F64X2_ZERO => map_low(Double, Word, |i| {
            Float::Single.encode(Float::Double.decode(input.get(i)))
        }),
        op::F64X2_PROMOTE_LOW_F32X4 => map_low(Word, Double, |i| {
            Float::Double.encode(Float::Single.decode(input.get(i)))
        }),
        op::I32X4_TRUNC_SAT_F32X4_S => truncate(input, Float::Single, Signed),
        op::I32X4_TRUNC_SAT_F32X4_U => truncate(input, Float::Single, Unsigned),
        op::I32X4_TRUNC_SAT_F64X2_S_ZERO => truncate(input, Float::Double, Signed),
        op::I32X4_TRUNC_SAT_F64X2_U_ZERO => truncate(input, Float::Double, Unsigned),
        op::F32X4_CONVERT_I32X4_S => convert_int(input, Float::Single, Signed),
        op::F32X4_CONVERT_I32X4_U => convert_int(input, Float::Single, Unsigned),
        op::F64X2_CONVERT_LOW_I32X4_S => convert_int(input, Float::Double, Signed),
        op::F64X2_CONVERT_LOW_I32X4_U => convert_int(input, Float::Double, Unsigned),
        _ => return Err(Trap::InvalidState),
    })
}

fn truncate(input: Vector, shape: Float, signedness: Signedness) -> Value {
    map_low(Width::from(shape), Word, |i| {
        let x = shape.decode(input.get(i));
        let lane: u32 = match signedness {
            Signed => i32::trunc_sat(x).cast_unsigned(),
            Unsigned => u32::trunc_sat(x),
        };
        u64::from(lane)
    })
}

fn convert_int(input: Vector, shape: Float, signedness: Signedness) -> Value {
    map_low(Word, Width::from(shape), |i| {
        let bits = low_word(input.get(i));
        let integer = match signedness {
            Signed => willclimb_real::ExactInteger::I32(bits.cast_signed()),
            Unsigned => willclimb_real::ExactInteger::U32(bits),
        };
        shape.convert(integer)
    })
}

/// Ignore unused high inputs and leave unused high outputs zero.
fn map_low(source: Width, dest: Width, mut f: impl FnMut(Lane) -> u64) -> Value {
    let mut result = Vector(0);
    for (input, output) in source.indices().zip(dest.indices()) {
        result.insert(output, f(input));
    }
    result.value()
}

fn map(width: Width, mut f: impl FnMut(Lane) -> u64) -> Value {
    let mut vector = Vector(0);
    for lane in width.indices() {
        vector.insert(lane, f(lane));
    }
    vector.value()
}
