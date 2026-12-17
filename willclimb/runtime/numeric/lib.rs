//! Scalar WebAssembly Core numeric instructions. Operands are popped
//! right to left. Wrapping and trapping follow the guest integer width.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::low_word;
use willclimb_opcode::{self as op, Opcode};
use willclimb_real::{Binary, Float, Integer, Overflow, Signedness, Unary};
use willclimb_value::{Trap, Value};

pub use willclimb_simd::LaneIndex;

// Keep the computation at native width so shifts, rotates and signed
// division have the right width and overflow behavior.
macro_rules! arithmetic {
    ($name:ident, $int:ty, $val:ident, $get:ident) => {
        fn $name(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
            let b = pop()?.$get()?;
            let bits = match op {
                op::I32_CLZ | op::I64_CLZ => Some(b.leading_zeros()),
                op::I32_CTZ | op::I64_CTZ => Some(b.trailing_zeros()),
                op::I32_POPCNT | op::I64_POPCNT => Some(b.count_ones()),
                _ => None,
            };
            if let Some(count) = bits {
                return Ok(Value::$val(<$int>::from(count.cast_signed())));
            }
            let a = pop()?.$get()?;
            let (x, y) = (a.cast_unsigned(), b.cast_unsigned());
            let shift = low_word(u64::from(y));
            let result = match op {
                op::I32_ADD | op::I64_ADD => a.wrapping_add(b),
                op::I32_SUB | op::I64_SUB => a.wrapping_sub(b),
                op::I32_MUL | op::I64_MUL => a.wrapping_mul(b),
                op::I32_DIV_S | op::I64_DIV_S if b == 0 => return Err(Trap::DivideByZero),
                op::I32_DIV_S | op::I64_DIV_S => a.checked_div(b).ok_or(Trap::IntegerOverflow)?,
                op::I32_DIV_U | op::I64_DIV_U => {
                    x.checked_div(y).ok_or(Trap::DivideByZero)?.cast_signed()
                }
                // MIN % -1 is zero, unlike MIN / -1 which traps.
                op::I32_REM_S | op::I64_REM_S if b == -1 => 0,
                op::I32_REM_S | op::I64_REM_S => a.checked_rem(b).ok_or(Trap::DivideByZero)?,
                op::I32_REM_U | op::I64_REM_U => {
                    x.checked_rem(y).ok_or(Trap::DivideByZero)?.cast_signed()
                }
                op::I32_AND | op::I64_AND => a & b,
                op::I32_OR | op::I64_OR => a | b,
                op::I32_XOR | op::I64_XOR => a ^ b,
                op::I32_SHL | op::I64_SHL => a.wrapping_shl(shift),
                op::I32_SHR_S | op::I64_SHR_S => a.wrapping_shr(shift),
                op::I32_SHR_U | op::I64_SHR_U => x.wrapping_shr(shift).cast_signed(),
                op::I32_ROTL | op::I64_ROTL => a.rotate_left(shift),
                op::I32_ROTR | op::I64_ROTR => a.rotate_right(shift),
                _ => return Err(Trap::InvalidState),
            };
            Ok(Value::$val(result))
        }
    };
}

pub fn numeric(
    op: Opcode,
    lane: LaneIndex,
    shuffle: [u8; size_of::<u128>()],
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Value, Trap> {
    Ok(match op {
        op::I32_EQZ => Value::I32(i32::from(pop()?.i32()? == 0)),
        _ if op.between(op::I32_EQ, op::I32_GE_U) => {
            let b = i64::from(pop()?.i32()?);
            let a = i64::from(pop()?.i32()?);
            let test = willclimb_simd::compare(op, a, b)?;
            Value::I32(i32::from(test))
        }
        op::I64_EQZ => Value::I32(i32::from(pop()?.i64()? == 0)),
        _ if op.between(op::I64_EQ, op::I64_GE_U) => {
            let b = pop()?.i64()?;
            let a = pop()?.i64()?;
            let test = willclimb_simd::compare(op, a, b)?;
            Value::I32(i32::from(test))
        }
        _ if op.between(op::F32_EQ, op::F32_GE) => {
            let b = f64::from(pop()?.f32()?);
            let a = f64::from(pop()?.f32()?);
            let test = willclimb_real::compare(op, a, b)?;
            Value::I32(i32::from(test))
        }
        _ if op.between(op::F64_EQ, op::F64_GE) => {
            let b = pop()?.f64()?;
            let a = pop()?.f64()?;
            let test = willclimb_real::compare(op, a, b)?;
            Value::I32(i32::from(test))
        }
        _ if op.between(op::I32_CLZ, op::I32_ROTR) => return i32_op(op, pop),
        _ if op.between(op::I64_CLZ, op::I64_ROTR) => return i64_op(op, pop),
        _ if op.between(op::F32_ABS, op::F32_COPYSIGN) => {
            let r = float_op(op, Float::Single, || Ok(u64::from(pop()?.f32()?.to_bits())))?;
            Value::F32(low_word(r))
        }
        _ if op.between(op::F64_ABS, op::F64_COPYSIGN) => {
            let r = float_op(op, Float::Double, || Ok(pop()?.f64()?.to_bits()))?;
            Value::F64(r)
        }
        _ if op.between(op::I32_WRAP_I64, op::I64_EXTEND32_S)
            || op.between(op::I32_TRUNC_SAT_F32_S, op::I64_TRUNC_SAT_F64_U) =>
        {
            return convert(op, pop()?);
        }
        _ if op.between(op::I8X16_SHUFFLE, op::I32X4_RELAXED_DOT_I8X16_I7X16_ADD_S) => {
            return willclimb_simd::execute(op, lane, shuffle, pop);
        }
        _ => return Err(Trap::InvalidState),
    })
}

arithmetic!(i32_op, i32, I32, i32);
arithmetic!(i64_op, i64, I64, i64);

fn float_op(
    op: Opcode,
    shape: Float,
    mut pop: impl FnMut() -> Result<u64, Trap>,
) -> Result<u64, Trap> {
    let b = pop()?;
    let binary = match op {
        op::F32_ABS | op::F64_ABS => return Ok(shape.unary(Unary::Abs, b)),
        op::F32_NEG | op::F64_NEG => return Ok(shape.unary(Unary::Neg, b)),
        op::F32_CEIL | op::F64_CEIL => return Ok(shape.unary(Unary::Ceil, b)),
        op::F32_FLOOR | op::F64_FLOOR => return Ok(shape.unary(Unary::Floor, b)),
        op::F32_TRUNC | op::F64_TRUNC => return Ok(shape.unary(Unary::Trunc, b)),
        op::F32_NEAREST | op::F64_NEAREST => return Ok(shape.unary(Unary::Nearest, b)),
        op::F32_SQRT | op::F64_SQRT => return Ok(shape.unary(Unary::Sqrt, b)),
        op::F32_ADD | op::F64_ADD => Binary::Add,
        op::F32_SUB | op::F64_SUB => Binary::Sub,
        op::F32_MUL | op::F64_MUL => Binary::Mul,
        op::F32_DIV | op::F64_DIV => Binary::Div,
        op::F32_MIN | op::F64_MIN => Binary::Min,
        op::F32_MAX | op::F64_MAX => Binary::Max,
        op::F32_COPYSIGN | op::F64_COPYSIGN => Binary::CopySign,
        _ => return Err(Trap::InvalidState),
    };
    Ok(shape.binary(binary, pop()?, b))
}

fn convert(op: Opcode, input: Value) -> Result<Value, Trap> {
    Ok(match op {
        op::I32_WRAP_I64 => Value::I32(low_word(input.i64()?.cast_unsigned()).cast_signed()),
        op::I64_EXTEND_I32_S => Value::I64(i64::from(input.i32()?)),
        op::I64_EXTEND_I32_U => Value::I64(i64::from(input.i32()?.cast_unsigned())),
        _ if op.between(op::F32_CONVERT_I32_S, op::F32_CONVERT_I64_U) => {
            Value::F32(low_word(to_float(op, Float::Single, input)?))
        }
        op::F32_DEMOTE_F64 => Value::F32(low_word(Float::Single.encode(input.f64()?))),
        _ if op.between(op::F64_CONVERT_I32_S, op::F64_CONVERT_I64_U) => {
            Value::F64(to_float(op, Float::Double, input)?)
        }
        op::F64_PROMOTE_F32 => Value::F64(Float::Double.encode(f64::from(input.f32()?))),
        op::I32_REINTERPRET_F32 => Value::I32(input.f32()?.to_bits().cast_signed()),
        op::I64_REINTERPRET_F64 => Value::I64(input.f64()?.to_bits().cast_signed()),
        op::F32_REINTERPRET_I32 => Value::F32(input.i32()?.cast_unsigned()),
        op::F64_REINTERPRET_I64 => Value::F64(input.i64()?.cast_unsigned()),
        op::I32_EXTEND8_S => {
            let [byte, ..] = input.i32()?.to_le_bytes();
            Value::I32(i32::from(byte.cast_signed()))
        }
        op::I32_EXTEND16_S => {
            let [lo, hi, ..] = input.i32()?.to_le_bytes();
            Value::I32(i32::from(i16::from_le_bytes([lo, hi])))
        }
        op::I64_EXTEND8_S => {
            let [byte, ..] = input.i64()?.to_le_bytes();
            Value::I64(i64::from(byte.cast_signed()))
        }
        op::I64_EXTEND16_S => {
            let [lo, hi, ..] = input.i64()?.to_le_bytes();
            Value::I64(i64::from(i16::from_le_bytes([lo, hi])))
        }
        op::I64_EXTEND32_S => Value::I64(i64::from(
            low_word(input.i64()?.cast_unsigned()).cast_signed(),
        )),
        _ => return truncate(op, input),
    })
}

fn to_float(op: Opcode, shape: Float, input: Value) -> Result<u64, Trap> {
    let (bits, signedness) = match op {
        op::F32_CONVERT_I32_S | op::F64_CONVERT_I32_S => {
            (i64::from(input.i32()?).cast_unsigned(), Signedness::Signed)
        }
        op::F32_CONVERT_I32_U | op::F64_CONVERT_I32_U => (
            u64::from(input.i32()?.cast_unsigned()),
            Signedness::Unsigned,
        ),
        op::F32_CONVERT_I64_S | op::F64_CONVERT_I64_S => {
            (input.i64()?.cast_unsigned(), Signedness::Signed)
        }
        op::F32_CONVERT_I64_U | op::F64_CONVERT_I64_U => {
            (input.i64()?.cast_unsigned(), Signedness::Unsigned)
        }
        _ => return Err(Trap::InvalidState),
    };
    Ok(shape.convert(bits, signedness))
}

fn truncate(op: Opcode, input: Value) -> Result<Value, Trap> {
    let (int, value, overflow) = match op {
        op::I32_TRUNC_F32_S => (Integer::I32, f64::from(input.f32()?), Overflow::Trap),
        op::I32_TRUNC_F32_U => (Integer::U32, f64::from(input.f32()?), Overflow::Trap),
        op::I32_TRUNC_F64_S => (Integer::I32, input.f64()?, Overflow::Trap),
        op::I32_TRUNC_F64_U => (Integer::U32, input.f64()?, Overflow::Trap),
        op::I64_TRUNC_F32_S => (Integer::I64, f64::from(input.f32()?), Overflow::Trap),
        op::I64_TRUNC_F32_U => (Integer::U64, f64::from(input.f32()?), Overflow::Trap),
        op::I64_TRUNC_F64_S => (Integer::I64, input.f64()?, Overflow::Trap),
        op::I64_TRUNC_F64_U => (Integer::U64, input.f64()?, Overflow::Trap),
        op::I32_TRUNC_SAT_F32_S => (Integer::I32, f64::from(input.f32()?), Overflow::Saturate),
        op::I32_TRUNC_SAT_F32_U => (Integer::U32, f64::from(input.f32()?), Overflow::Saturate),
        op::I32_TRUNC_SAT_F64_S => (Integer::I32, input.f64()?, Overflow::Saturate),
        op::I32_TRUNC_SAT_F64_U => (Integer::U32, input.f64()?, Overflow::Saturate),
        op::I64_TRUNC_SAT_F32_S => (Integer::I64, f64::from(input.f32()?), Overflow::Saturate),
        op::I64_TRUNC_SAT_F32_U => (Integer::U64, f64::from(input.f32()?), Overflow::Saturate),
        op::I64_TRUNC_SAT_F64_S => (Integer::I64, input.f64()?, Overflow::Saturate),
        op::I64_TRUNC_SAT_F64_U => (Integer::U64, input.f64()?, Overflow::Saturate),
        _ => return Err(Trap::InvalidState),
    };
    let bits = int.trunc(value, overflow)?;
    Ok(match int {
        Integer::I32 | Integer::U32 => Value::I32(low_word(bits).cast_signed()),
        Integer::I64 | Integer::U64 => Value::I64(bits.cast_signed()),
    })
}
