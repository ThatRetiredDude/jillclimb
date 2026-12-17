//! Portable WebAssembly Core SIMD. Each relaxed operation chooses a
//! deterministic result independently of the host's instruction set.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::low_word;
use willclimb_opcode::{self as op, Opcode};
use willclimb_real::Signedness::{Signed, Unsigned};
use willclimb_real::{Binary, Float, Integer, Overflow, Signedness, Unary};
use willclimb_value::{Trap, Value};

use self::Width::{Byte, Double, Half, Word};

/// The lane number in a v128 instruction, not a bit or byte offset.
/// The instruction determines the valid range.
#[derive(Clone, Copy)]
pub struct LaneIndex(u32);

impl From<u32> for LaneIndex {
    fn from(lane: u32) -> Self {
        Self(lane)
    }
}

#[derive(Clone, Copy)]
enum Width {
    Byte,
    Half,
    Word,
    Double,
}

impl Width {
    const fn bits(self) -> u32 {
        match self {
            Self::Byte => u8::BITS,
            Self::Half => u16::BITS,
            Self::Word => u32::BITS,
            Self::Double => u64::BITS,
        }
    }

    const fn lanes(self) -> u32 {
        u128::BITS.div_ceil(self.bits())
    }

    fn indices(self) -> impl Iterator<Item = LaneIndex> {
        (0..self.lanes()).map(LaneIndex)
    }

    const fn mask(self) -> u64 {
        u64::MAX.unbounded_shr(u64::BITS.wrapping_sub(self.bits()))
    }

    const fn signed(self, bits: u64) -> i64 {
        let shift = u64::BITS.wrapping_sub(self.bits());
        bits.cast_signed().wrapping_shl(shift).wrapping_shr(shift)
    }

    fn saturate(self, n: i64, signedness: Signedness) -> u64 {
        match signedness {
            Signed => {
                let max = (self.mask() >> 1).cast_signed();
                n.clamp(!max, max).cast_unsigned()
            }
            Unsigned => n.max(0).cast_unsigned().min(self.mask()),
        }
    }

    fn map(self, mut f: impl FnMut(LaneIndex) -> Result<u64, Trap>) -> Result<Value, Trap> {
        let mut vector = Vector(0);
        for lane in self.indices() {
            vector.insert(self, lane, f(lane)?);
        }
        Ok(vector.value())
    }
}

impl From<Float> for Width {
    fn from(shape: Float) -> Self {
        match shape {
            Float::Single => Self::Word,
            Float::Double => Self::Double,
        }
    }
}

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

    const fn get(self, width: Width, lane: LaneIndex) -> u64 {
        let bits = self.0.unbounded_shr(lane.0.wrapping_mul(width.bits()));
        let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = bits.to_le_bytes();
        u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]) & width.mask()
    }

    const fn signed(self, width: Width, lane: LaneIndex) -> i64 {
        width.signed(self.get(width, lane))
    }

    const fn extended(self, width: Width, lane: LaneIndex, signedness: Signedness) -> u64 {
        match signedness {
            Signed => self.signed(width, lane).cast_unsigned(),
            Unsigned => self.get(width, lane),
        }
    }

    fn insert(&mut self, width: Width, lane: LaneIndex, bits: u64) {
        let shift = lane.0.wrapping_mul(width.bits());
        let mask = u128::from(width.mask()).unbounded_shl(shift);
        self.0 = (self.0 & !mask) | (u128::from(bits).unbounded_shl(shift) & mask);
    }

    fn replace(mut self, width: Width, lane: LaneIndex, bits: u64) -> Result<Value, Trap> {
        if lane.0 >= width.lanes() {
            return Err(Trap::InvalidState);
        }
        self.insert(width, lane, bits);
        Ok(self.value())
    }

    const fn extract(self, width: Width, lane: LaneIndex) -> Result<u64, Trap> {
        if lane.0 >= width.lanes() {
            return Err(Trap::InvalidState);
        }
        Ok(self.get(width, lane))
    }

    const fn extract_i32(
        self,
        width: Width,
        lane: LaneIndex,
        signedness: Signedness,
    ) -> Result<Value, Trap> {
        if lane.0 >= width.lanes() {
            return Err(Trap::InvalidState);
        }
        Ok(Value::I32(
            low_word(self.extended(width, lane, signedness)).cast_signed(),
        ))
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

pub fn execute(
    op: Opcode,
    lane: LaneIndex,
    shuffle: [u8; size_of::<u128>()],
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Value, Trap> {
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
        op::I8X16_SHUFFLE | op::I8X16_SWIZZLE => {
            let b = Vector::from(pop()?)?;
            let a = Vector::from(pop()?)?;
            if op == op::I8X16_SHUFFLE {
                a.shuffle(b, shuffle)
            } else {
                Ok(a.swizzle(b))
            }
        }
        _ if op.between(op::I8X16_SPLAT, op::F64X2_REPLACE_LANE) => lanes(op, lane, pop),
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

fn lanes(
    op: Opcode,
    lane: LaneIndex,
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Value, Trap> {
    let value = pop()?;
    let (width, bits) = match op {
        op::I8X16_SPLAT | op::I8X16_REPLACE_LANE => (Byte, u64::from(value.i32()?.cast_unsigned())),
        op::I16X8_SPLAT | op::I16X8_REPLACE_LANE => (Half, u64::from(value.i32()?.cast_unsigned())),
        op::I32X4_SPLAT | op::I32X4_REPLACE_LANE => (Word, u64::from(value.i32()?.cast_unsigned())),
        op::I64X2_SPLAT | op::I64X2_REPLACE_LANE => (Double, value.i64()?.cast_unsigned()),
        op::F32X4_SPLAT | op::F32X4_REPLACE_LANE => (Word, u64::from(value.f32()?.to_bits())),
        op::F64X2_SPLAT | op::F64X2_REPLACE_LANE => (Double, value.f64()?.to_bits()),
        _ => {
            let vector = Vector::from(value)?;
            return match op {
                op::I8X16_EXTRACT_LANE_S => vector.extract_i32(Byte, lane, Signed),
                op::I8X16_EXTRACT_LANE_U => vector.extract_i32(Byte, lane, Unsigned),
                op::I16X8_EXTRACT_LANE_S => vector.extract_i32(Half, lane, Signed),
                op::I16X8_EXTRACT_LANE_U => vector.extract_i32(Half, lane, Unsigned),
                op::I32X4_EXTRACT_LANE => vector.extract_i32(Word, lane, Signed),
                op::I64X2_EXTRACT_LANE => {
                    Ok(Value::I64(vector.extract(Double, lane)?.cast_signed()))
                }
                op::F32X4_EXTRACT_LANE => Ok(Value::F32(low_word(vector.extract(Word, lane)?))),
                op::F64X2_EXTRACT_LANE => Ok(Value::F64(vector.extract(Double, lane)?)),
                _ => Err(Trap::InvalidState),
            };
        }
    };
    if op.between(op::I8X16_SPLAT, op::F64X2_SPLAT) {
        width.map(|_| Ok(bits))
    } else {
        Vector::from(pop()?)?.replace(width, lane, bits)
    }
}

/// Sign extension preserves unsigned ordering too, provided that both
/// operands originated in lanes of the same width.
pub const fn compare(op: Opcode, a: i64, b: i64) -> Result<bool, Trap> {
    let (x, y) = (a.cast_unsigned(), b.cast_unsigned());
    Ok(match op {
        op::I32_EQ | op::I64_EQ | op::I8X16_EQ | op::I16X8_EQ | op::I32X4_EQ | op::I64X2_EQ => {
            a == b
        }
        op::I32_NE | op::I64_NE | op::I8X16_NE | op::I16X8_NE | op::I32X4_NE | op::I64X2_NE => {
            a != b
        }
        op::I32_LT_S
        | op::I64_LT_S
        | op::I8X16_LT_S
        | op::I16X8_LT_S
        | op::I32X4_LT_S
        | op::I64X2_LT_S => a < b,
        op::I32_LT_U | op::I64_LT_U | op::I8X16_LT_U | op::I16X8_LT_U | op::I32X4_LT_U => x < y,
        op::I32_GT_S
        | op::I64_GT_S
        | op::I8X16_GT_S
        | op::I16X8_GT_S
        | op::I32X4_GT_S
        | op::I64X2_GT_S => a > b,
        op::I32_GT_U | op::I64_GT_U | op::I8X16_GT_U | op::I16X8_GT_U | op::I32X4_GT_U => x > y,
        op::I32_LE_S
        | op::I64_LE_S
        | op::I8X16_LE_S
        | op::I16X8_LE_S
        | op::I32X4_LE_S
        | op::I64X2_LE_S => a <= b,
        op::I32_LE_U | op::I64_LE_U | op::I8X16_LE_U | op::I16X8_LE_U | op::I32X4_LE_U => x <= y,
        op::I32_GE_S
        | op::I64_GE_S
        | op::I8X16_GE_S
        | op::I16X8_GE_S
        | op::I32X4_GE_S
        | op::I64X2_GE_S => a >= b,
        op::I32_GE_U | op::I64_GE_U | op::I8X16_GE_U | op::I16X8_GE_U | op::I32X4_GE_U => x >= y,
        _ => return Err(Trap::InvalidState),
    })
}

fn compare_lanes(op: Opcode, a: Vector, b: Vector) -> Result<Value, Trap> {
    let (width, float) = match op {
        _ if op.between(op::I8X16_EQ, op::I8X16_GE_U) => (Byte, None),
        _ if op.between(op::I16X8_EQ, op::I16X8_GE_U) => (Half, None),
        _ if op.between(op::I32X4_EQ, op::I32X4_GE_U) => (Word, None),
        _ if op.between(op::F32X4_EQ, op::F32X4_GE) => (Word, Some(Float::Single)),
        _ if op.between(op::F64X2_EQ, op::F64X2_GE) => (Double, Some(Float::Double)),
        _ if op.between(op::I64X2_EQ, op::I64X2_GE_S) => (Double, None),
        _ => return Err(Trap::InvalidState),
    };
    width.map(|i| {
        let result = if let Some(shape) = float {
            let x = shape.decode(a.get(width, i));
            let y = shape.decode(b.get(width, i));
            willclimb_real::compare(op, x, y)?
        } else {
            compare(op, a.signed(width, i), b.signed(width, i))?
        };
        Ok(if result { u64::MAX } else { 0 })
    })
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
        return width.map(|i| {
            let value = vector.get(width, i);
            Ok(match shift {
                Shift::Left => value.wrapping_shl(distance),
                Shift::Right(Signed) => width.signed(value).wrapping_shr(distance).cast_unsigned(),
                Shift::Right(Unsigned) => value.wrapping_shr(distance),
            })
        });
    }
    let right = Vector::from(last)?;
    match op {
        op::I8X16_ABS | op::I16X8_ABS | op::I32X4_ABS | op::I64X2_ABS => {
            width.map(|i| Ok(right.signed(width, i).unsigned_abs()))
        }
        op::I8X16_NEG | op::I16X8_NEG | op::I32X4_NEG | op::I64X2_NEG => {
            width.map(|i| Ok(right.get(width, i).wrapping_neg()))
        }
        op::I8X16_POPCNT => width.map(|i| Ok(u64::from(right.get(width, i).count_ones()))),
        op::I8X16_ALL_TRUE | op::I16X8_ALL_TRUE | op::I32X4_ALL_TRUE | op::I64X2_ALL_TRUE => Ok(
            Value::I32(i32::from(width.indices().all(|i| right.get(width, i) != 0))),
        ),
        op::I8X16_BITMASK | op::I16X8_BITMASK | op::I32X4_BITMASK | op::I64X2_BITMASK => {
            let mut mask = 0;
            for i in width.indices() {
                mask |= i32::from(right.signed(width, i) < 0).wrapping_shl(i.0);
            }
            Ok(Value::I32(mask))
        }
        _ => integer_binary(op, width, Vector::from(pop()?)?, right),
    }
}

fn integer_binary(op: Opcode, width: Width, left: Vector, right: Vector) -> Result<Value, Trap> {
    width.map(|i| {
        let x = left.get(width, i);
        let y = right.get(width, i);
        let a = width.signed(x);
        let b = width.signed(y);
        Ok(match op {
            op::I16X8_Q15MULR_SAT_S => {
                const FRACTION_BITS: u32 = i16::BITS - 1;
                const ROUND_BIAS: i64 = 1 << (FRACTION_BITS - 1);

                let rounded = a.wrapping_mul(b).wrapping_add(ROUND_BIAS) >> FRACTION_BITS;
                width.saturate(rounded, Signed)
            }
            op::I8X16_ADD | op::I16X8_ADD | op::I32X4_ADD | op::I64X2_ADD => x.wrapping_add(y),
            op::I8X16_ADD_SAT_S | op::I16X8_ADD_SAT_S => width.saturate(a.wrapping_add(b), Signed),
            op::I8X16_ADD_SAT_U | op::I16X8_ADD_SAT_U => x.wrapping_add(y).min(width.mask()),
            op::I8X16_SUB | op::I16X8_SUB | op::I32X4_SUB | op::I64X2_SUB => x.wrapping_sub(y),
            op::I8X16_SUB_SAT_S | op::I16X8_SUB_SAT_S => width.saturate(a.wrapping_sub(b), Signed),
            op::I8X16_SUB_SAT_U | op::I16X8_SUB_SAT_U => x.saturating_sub(y),
            op::I16X8_MUL | op::I32X4_MUL | op::I64X2_MUL => x.wrapping_mul(y),
            op::I8X16_MIN_S | op::I16X8_MIN_S | op::I32X4_MIN_S => a.min(b).cast_unsigned(),
            op::I8X16_MIN_U | op::I16X8_MIN_U | op::I32X4_MIN_U => x.min(y),
            op::I8X16_MAX_S | op::I16X8_MAX_S | op::I32X4_MAX_S => a.max(b).cast_unsigned(),
            op::I8X16_MAX_U | op::I16X8_MAX_U | op::I32X4_MAX_U => x.max(y),
            op::I8X16_AVGR_U | op::I16X8_AVGR_U => x.wrapping_add(y).wrapping_add(1) >> 1,
            _ => return Err(Trap::InvalidState),
        })
    })
}

fn narrow(op: Opcode, left: Vector, right: Vector) -> Result<Value, Trap> {
    let (wide, narrow, signedness) = match op {
        op::I8X16_NARROW_I16X8_S => (Half, Byte, Signed),
        op::I8X16_NARROW_I16X8_U => (Half, Byte, Unsigned),
        op::I16X8_NARROW_I32X4_S => (Word, Half, Signed),
        op::I16X8_NARROW_I32X4_U => (Word, Half, Unsigned),
        _ => return Err(Trap::InvalidState),
    };
    narrow.map(|i| {
        // The input is signed even for unsigned saturation.
        let x = if i.0 < wide.lanes() {
            left.signed(wide, i)
        } else {
            right.signed(wide, LaneIndex(i.0.wrapping_sub(wide.lanes())))
        };
        Ok(narrow.saturate(x, signedness))
    })
}

fn pairwise(op: Opcode, vector: Vector) -> Result<Value, Trap> {
    let (narrow, wide, signedness) = match op {
        op::I16X8_EXTADD_PAIRWISE_I8X16_S => (Byte, Half, Signed),
        op::I16X8_EXTADD_PAIRWISE_I8X16_U => (Byte, Half, Unsigned),
        op::I32X4_EXTADD_PAIRWISE_I16X8_S => (Half, Word, Signed),
        op::I32X4_EXTADD_PAIRWISE_I16X8_U => (Half, Word, Unsigned),
        _ => return Err(Trap::InvalidState),
    };
    let read = |i| vector.extended(narrow, LaneIndex(i), signedness);
    wide.map(|i| {
        let first = i.0.wrapping_mul(2);
        Ok(read(first).wrapping_add(read(first.wrapping_add(1))))
    })
}

fn extend(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    use Widen::{ExtendHigh, ExtendLow, MultiplyHigh, MultiplyLow};

    let (narrow, wide, operation, signedness) = match op {
        op::I16X8_EXTEND_LOW_I8X16_S => (Byte, Half, ExtendLow, Signed),
        op::I16X8_EXTEND_HIGH_I8X16_S => (Byte, Half, ExtendHigh, Signed),
        op::I16X8_EXTEND_LOW_I8X16_U => (Byte, Half, ExtendLow, Unsigned),
        op::I16X8_EXTEND_HIGH_I8X16_U => (Byte, Half, ExtendHigh, Unsigned),
        op::I16X8_EXTMUL_LOW_I8X16_S => (Byte, Half, MultiplyLow, Signed),
        op::I16X8_EXTMUL_HIGH_I8X16_S => (Byte, Half, MultiplyHigh, Signed),
        op::I16X8_EXTMUL_LOW_I8X16_U => (Byte, Half, MultiplyLow, Unsigned),
        op::I16X8_EXTMUL_HIGH_I8X16_U => (Byte, Half, MultiplyHigh, Unsigned),
        op::I32X4_EXTEND_LOW_I16X8_S => (Half, Word, ExtendLow, Signed),
        op::I32X4_EXTEND_HIGH_I16X8_S => (Half, Word, ExtendHigh, Signed),
        op::I32X4_EXTEND_LOW_I16X8_U => (Half, Word, ExtendLow, Unsigned),
        op::I32X4_EXTEND_HIGH_I16X8_U => (Half, Word, ExtendHigh, Unsigned),
        op::I32X4_EXTMUL_LOW_I16X8_S => (Half, Word, MultiplyLow, Signed),
        op::I32X4_EXTMUL_HIGH_I16X8_S => (Half, Word, MultiplyHigh, Signed),
        op::I32X4_EXTMUL_LOW_I16X8_U => (Half, Word, MultiplyLow, Unsigned),
        op::I32X4_EXTMUL_HIGH_I16X8_U => (Half, Word, MultiplyHigh, Unsigned),
        op::I64X2_EXTEND_LOW_I32X4_S => (Word, Double, ExtendLow, Signed),
        op::I64X2_EXTEND_HIGH_I32X4_S => (Word, Double, ExtendHigh, Signed),
        op::I64X2_EXTEND_LOW_I32X4_U => (Word, Double, ExtendLow, Unsigned),
        op::I64X2_EXTEND_HIGH_I32X4_U => (Word, Double, ExtendHigh, Unsigned),
        op::I64X2_EXTMUL_LOW_I32X4_S => (Word, Double, MultiplyLow, Signed),
        op::I64X2_EXTMUL_HIGH_I32X4_S => (Word, Double, MultiplyHigh, Signed),
        op::I64X2_EXTMUL_LOW_I32X4_U => (Word, Double, MultiplyLow, Unsigned),
        op::I64X2_EXTMUL_HIGH_I32X4_U => (Word, Double, MultiplyHigh, Unsigned),
        _ => return Err(Trap::InvalidState),
    };
    let base = match operation {
        ExtendLow | MultiplyLow => 0,
        ExtendHigh | MultiplyHigh => wide.lanes(),
    };
    let read =
        |v: Vector, i: LaneIndex| v.extended(narrow, LaneIndex(base.wrapping_add(i.0)), signedness);
    let right = Vector::from(pop()?)?;
    match operation {
        MultiplyLow | MultiplyHigh => {
            let left = Vector::from(pop()?)?;
            wide.map(|i| Ok(read(left, i).wrapping_mul(read(right, i))))
        }
        ExtendLow | ExtendHigh => wide.map(|i| Ok(read(right, i))),
    }
}

fn dot(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    // Choose signed products with wrapping additions. The add variant
    // accumulates four products at the destination width.
    let (source, dest, acc) = match op {
        op::I32X4_DOT_I16X8_S => (Half, Word, Vector(0)),
        op::I16X8_RELAXED_DOT_I8X16_I7X16_S => (Byte, Half, Vector(0)),
        op::I32X4_RELAXED_DOT_I8X16_I7X16_ADD_S => (Byte, Word, Vector::from(pop()?)?),
        _ => return Err(Trap::InvalidState),
    };
    let right = Vector::from(pop()?)?;
    let left = Vector::from(pop()?)?;
    let count = dest.bits().div_ceil(source.bits());
    dest.map(|i| {
        let mut sum = acc.signed(dest, i);
        for offset in 0..count {
            let lane = LaneIndex(i.0.wrapping_mul(count).wrapping_add(offset));
            let product = left
                .signed(source, lane)
                .wrapping_mul(right.signed(source, lane));
            sum = sum.wrapping_add(product);
        }
        Ok(sum.cast_unsigned())
    })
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
        op::F32X4_ABS | op::F64X2_ABS => Some(Unary::Abs),
        op::F32X4_NEG | op::F64X2_NEG => Some(Unary::Neg),
        op::F32X4_SQRT | op::F64X2_SQRT => Some(Unary::Sqrt),
        _ => None,
    };
    if let Some(kind) = unary {
        return width.map(|i| Ok(shape.unary(kind, last.get(width, i))));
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
            return width.map(|i| {
                let a = first.get(width, i);
                let a = if matches!(op, op::F32X4_RELAXED_NMADD | op::F64X2_RELAXED_NMADD) {
                    shape.unary(Unary::Neg, a)
                } else {
                    a
                };
                let product = shape.binary(Binary::Mul, a, left.get(width, i));
                Ok(shape.binary(Binary::Add, product, last.get(width, i)))
            });
        }
        _ => return Err(Trap::InvalidState),
    };
    width.map(|i| Ok(shape.binary(kind, left.get(width, i), last.get(width, i))))
}

fn convert(op: Opcode, input: Vector) -> Result<Value, Trap> {
    match op {
        op::F32X4_DEMOTE_F64X2_ZERO => Word.map(|i| {
            if i.0 >= Double.lanes() {
                return Ok(0);
            }
            Ok(Float::Single.encode(Float::Double.decode(input.get(Double, i))))
        }),
        op::F64X2_PROMOTE_LOW_F32X4 => {
            Double.map(|i| Ok(Float::Double.encode(Float::Single.decode(input.get(Word, i)))))
        }
        op::I32X4_TRUNC_SAT_F32X4_S => truncate(input, Float::Single, Integer::I32),
        op::I32X4_TRUNC_SAT_F32X4_U => truncate(input, Float::Single, Integer::U32),
        op::I32X4_TRUNC_SAT_F64X2_S_ZERO => truncate(input, Float::Double, Integer::I32),
        op::I32X4_TRUNC_SAT_F64X2_U_ZERO => truncate(input, Float::Double, Integer::U32),
        op::F32X4_CONVERT_I32X4_S => convert_int(input, Float::Single, Signed),
        op::F32X4_CONVERT_I32X4_U => convert_int(input, Float::Single, Unsigned),
        op::F64X2_CONVERT_LOW_I32X4_S => convert_int(input, Float::Double, Signed),
        op::F64X2_CONVERT_LOW_I32X4_U => convert_int(input, Float::Double, Unsigned),
        _ => Err(Trap::InvalidState),
    }
}

fn truncate(input: Vector, shape: Float, int: Integer) -> Result<Value, Trap> {
    let width = Width::from(shape);
    Word.map(|i| {
        if i.0 >= width.lanes() {
            return Ok(0);
        }
        int.trunc(shape.decode(input.get(width, i)), Overflow::Saturate)
    })
}

fn convert_int(input: Vector, shape: Float, signedness: Signedness) -> Result<Value, Trap> {
    Width::from(shape).map(|i| Ok(shape.convert(input.extended(Word, i, signedness), signedness)))
}
