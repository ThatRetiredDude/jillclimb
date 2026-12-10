//! Scalar WebAssembly Core numeric instructions. Operands are popped
//! right to left. Wrapping and trapping follow the guest integer width.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::low_word;
use willclimb_real::{Binary, Float, Integer, Unary};
use willclimb_value::{Trap, Value};

// The i32 and i64 arithmetic opcodes have the same order. Keep the
// computation at native width so shifts, rotates and signed division
// have the right width and overflow behavior.
macro_rules! arithmetic {
    ($name:ident, $int:ty, $val:ident, $get:ident) => {
        fn $name(op: u32, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
            let b = pop()?.$get()?;
            let bits = match op {
                0 => Some(b.leading_zeros()),
                1 => Some(b.trailing_zeros()),
                2 => Some(b.count_ones()),
                _ => None,
            };
            if let Some(count) = bits {
                return Ok(Value::$val(<$int>::from(count.cast_signed())));
            }
            let a = pop()?.$get()?;
            let (x, y) = (a.cast_unsigned(), b.cast_unsigned());
            let shift = low_word(u64::from(y));
            let result = match op {
                3 => a.wrapping_add(b),
                4 => a.wrapping_sub(b),
                5 => a.wrapping_mul(b),
                6..=9 if b == 0 => return Err(Trap::DivideByZero),
                6 => a.checked_div(b).ok_or(Trap::IntegerOverflow)?,
                7 => x.checked_div(y).ok_or(Trap::DivideByZero)?.cast_signed(),
                // MIN % -1 is zero, unlike MIN / -1 which traps.
                8 if b == -1 => 0,
                8 => a.checked_rem(b).ok_or(Trap::DivideByZero)?,
                9 => x.checked_rem(y).ok_or(Trap::DivideByZero)?.cast_signed(),
                10 => a & b,
                11 => a | b,
                12 => a ^ b,
                13 => a.wrapping_shl(shift),
                14 => a.wrapping_shr(shift),
                15 => x.wrapping_shr(shift).cast_signed(),
                16 => a.rotate_left(shift),
                17 => a.rotate_right(shift),
                _ => return Err(Trap::InvalidState),
            };
            Ok(Value::$val(result))
        }
    };
}

pub fn numeric(
    op: u32,
    lane: u32,
    shuffle: [u8; 16],
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Value, Trap> {
    Ok(match op {
        0x45 => Value::I32(i32::from(pop()?.i32()? == 0)),
        0x46..=0x4f => {
            let b = i64::from(pop()?.i32()?);
            let a = i64::from(pop()?.i32()?);
            let test = willclimb_simd::compare(op.wrapping_sub(0x46), a, b)?;
            Value::I32(i32::from(test))
        }
        0x50 => Value::I32(i32::from(pop()?.i64()? == 0)),
        0x51..=0x5a => {
            let b = pop()?.i64()?;
            let a = pop()?.i64()?;
            let test = willclimb_simd::compare(op.wrapping_sub(0x51), a, b)?;
            Value::I32(i32::from(test))
        }
        0x5b..=0x60 => {
            let b = f64::from(pop()?.f32()?);
            let a = f64::from(pop()?.f32()?);
            let test = willclimb_real::compare(op.wrapping_sub(0x5b), a, b)?;
            Value::I32(i32::from(test))
        }
        0x61..=0x66 => {
            let b = pop()?.f64()?;
            let a = pop()?.f64()?;
            let test = willclimb_real::compare(op.wrapping_sub(0x61), a, b)?;
            Value::I32(i32::from(test))
        }
        0x67..=0x78 => return i32_op(op.wrapping_sub(0x67), pop),
        0x79..=0x8a => return i64_op(op.wrapping_sub(0x79), pop),
        0x8b..=0x98 => {
            let r = float_op(op.wrapping_sub(0x8b), Float::Single, || {
                Ok(u64::from(pop()?.f32()?.to_bits()))
            })?;
            Value::F32(low_word(r))
        }
        0x99..=0xa6 => {
            let r = float_op(op.wrapping_sub(0x99), Float::Double, || {
                Ok(pop()?.f64()?.to_bits())
            })?;
            Value::F64(r)
        }
        0xa7..=0xc4 | 0xfc00..=0xfc07 => return convert(op, pop()?),
        0xfd0d..=0xfe13 => {
            return willclimb_simd::execute(op.wrapping_sub(0xfd00), lane, shuffle, pop);
        }
        _ => return Err(Trap::InvalidState),
    })
}

arithmetic!(i32_op, i32, I32, i32);
arithmetic!(i64_op, i64, I64, i64);

fn float_op(
    op: u32,
    shape: Float,
    mut pop: impl FnMut() -> Result<u64, Trap>,
) -> Result<u64, Trap> {
    let b = pop()?;
    let binary = match op {
        0 => return Ok(shape.unary(Unary::Abs, b)),
        1 => return Ok(shape.unary(Unary::Neg, b)),
        2 => return Ok(shape.unary(Unary::Ceil, b)),
        3 => return Ok(shape.unary(Unary::Floor, b)),
        4 => return Ok(shape.unary(Unary::Trunc, b)),
        5 => return Ok(shape.unary(Unary::Nearest, b)),
        6 => return Ok(shape.unary(Unary::Sqrt, b)),
        7 => Binary::Add,
        8 => Binary::Sub,
        9 => Binary::Mul,
        10 => Binary::Div,
        11 => Binary::Min,
        12 => Binary::Max,
        13 => Binary::CopySign,
        _ => return Err(Trap::InvalidState),
    };
    Ok(shape.binary(binary, pop()?, b))
}

fn convert(op: u32, input: Value) -> Result<Value, Trap> {
    Ok(match op {
        0xa7 => Value::I32(low_word(input.i64()?.cast_unsigned()).cast_signed()),
        0xa8..=0xab => return truncate(op.wrapping_sub(0xa8), input, false),
        0xac => Value::I64(i64::from(input.i32()?)),
        0xad => Value::I64(i64::from(input.i32()?.cast_unsigned())),
        0xae..=0xb1 => return truncate(op.wrapping_sub(0xaa), input, false),
        0xfc00..=0xfc07 => return truncate(op.wrapping_sub(0xfc00), input, true),
        0xb2..=0xb5 => {
            let bits = to_float(op.wrapping_sub(0xb2), Float::Single, input)?;
            Value::F32(low_word(bits))
        }
        0xb6 => Value::F32(low_word(Float::Single.encode(input.f64()?))),
        0xb7..=0xba => Value::F64(to_float(op.wrapping_sub(0xb7), Float::Double, input)?),
        0xbb => Value::F64(Float::Double.encode(f64::from(input.f32()?))),
        0xbc => Value::I32(input.f32()?.to_bits().cast_signed()),
        0xbd => Value::I64(input.f64()?.to_bits().cast_signed()),
        0xbe => Value::F32(input.i32()?.cast_unsigned()),
        0xbf => Value::F64(input.i64()?.cast_unsigned()),
        0xc0 => Value::I32((input.i32()? << 24) >> 24),
        0xc1 => Value::I32((input.i32()? << 16) >> 16),
        0xc2 => Value::I64((input.i64()? << 56) >> 56),
        0xc3 => Value::I64((input.i64()? << 48) >> 48),
        0xc4 => Value::I64((input.i64()? << 32) >> 32),
        _ => return Err(Trap::InvalidState),
    })
}

fn to_float(op: u32, shape: Float, input: Value) -> Result<u64, Trap> {
    let x = match op {
        0 => i64::from(input.i32()?).cast_unsigned(),
        1 => u64::from(input.i32()?.cast_unsigned()),
        2 | 3 => input.i64()?.cast_unsigned(),
        _ => return Err(Trap::InvalidState),
    };
    Ok(shape.convert(x, op & 1 == 0))
}

fn truncate(op: u32, input: Value, saturating: bool) -> Result<Value, Trap> {
    let int = match op {
        0 | 2 => Integer::I32,
        1 | 3 => Integer::U32,
        4 | 6 => Integer::I64,
        5 | 7 => Integer::U64,
        _ => return Err(Trap::InvalidState),
    };
    let x = if op & 2 == 0 {
        f64::from(input.f32()?)
    } else {
        input.f64()?
    };
    let bits = int.trunc(x, saturating)?;
    Ok(match int {
        Integer::I32 | Integer::U32 => Value::I32(low_word(bits).cast_signed()),
        Integer::I64 | Integer::U64 => Value::I64(bits.cast_signed()),
    })
}
