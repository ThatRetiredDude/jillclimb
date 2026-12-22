//! Scalar WebAssembly Core numeric instructions. Operands are popped
//! right to left. Wrapping and trapping follow the guest integer width.
#![no_std]
#![forbid(unsafe_code)]

use climb_float::low_word;
use willclimb_opcode::{self as op, Opcode};
use willclimb_real::{Binary, Comparison, ExactInteger, Float, Truncate, Unary};
use willclimb_value::{Trap, Value};

pub use willclimb_simd::{lane, shuffle};

// Keep the computation at native width so shifts, rotates and signed
// division have the right width and overflow behavior.
macro_rules! arithmetic {
    ($name:ident, $val:ident, $get:ident) => {
        fn $name(
            op: IntBinary,
            mut pop: impl FnMut() -> Result<Value, Trap>,
        ) -> Result<Value, Trap> {
            let b = pop()?.$get()?;
            let a = pop()?.$get()?;
            let (x, y) = (a.cast_unsigned(), b.cast_unsigned());
            let shift = low_word(u64::from(y));
            let result = match op {
                IntBinary::Add => a.wrapping_add(b),
                IntBinary::Sub => a.wrapping_sub(b),
                IntBinary::Mul => a.wrapping_mul(b),
                IntBinary::DivS if b == 0 => return Err(Trap::DivideByZero),
                IntBinary::DivS => a.checked_div(b).ok_or(Trap::IntegerOverflow)?,
                IntBinary::DivU => x.checked_div(y).ok_or(Trap::DivideByZero)?.cast_signed(),
                // MIN % -1 is zero, unlike MIN / -1 which traps.
                IntBinary::RemS if b == -1 => 0,
                IntBinary::RemS => a.checked_rem(b).ok_or(Trap::DivideByZero)?,
                IntBinary::RemU => x.checked_rem(y).ok_or(Trap::DivideByZero)?.cast_signed(),
                IntBinary::And => a & b,
                IntBinary::Or => a | b,
                IntBinary::Xor => a ^ b,
                IntBinary::Shl => a.wrapping_shl(shift),
                IntBinary::ShrS => a.wrapping_shr(shift),
                IntBinary::ShrU => x.wrapping_shr(shift).cast_signed(),
                IntBinary::Rotl => a.rotate_left(shift),
                IntBinary::Rotr => a.rotate_right(shift),
            };
            Ok(Value::$val(result))
        }
    };
}

#[derive(Clone, Copy)]
enum IntBinary {
    Add,
    Sub,
    Mul,
    DivS,
    DivU,
    RemS,
    RemU,
    And,
    Or,
    Xor,
    Shl,
    ShrS,
    ShrU,
    Rotl,
    Rotr,
}

#[derive(Clone, Copy)]
enum Integer {
    I32,
    U32,
    I64,
    U64,
}

enum FloatOp {
    Abs,
    Neg,
    CopySign,
    Compare(Comparison),
    Unary(Unary),
    Binary(Binary),
}

impl FloatOp {
    fn apply(
        self,
        shape: Float,
        mut pop: impl FnMut() -> Result<Value, Trap>,
    ) -> Result<Value, Trap> {
        let mut bits = || match shape {
            Float::Single => Ok(u64::from(pop()?.f32()?.to_bits())),
            Float::Double => Ok(pop()?.f64()?.to_bits()),
        };
        let right = bits()?;
        let result = match self {
            Self::Compare(test) => {
                let left = shape.decode(bits()?);
                return Ok(Value::I32(i32::from(test.test(left, shape.decode(right)))));
            }
            Self::Abs => shape.abs(right),
            Self::Neg => shape.neg(right),
            Self::CopySign => shape.copysign(bits()?, right),
            Self::Unary(op) => shape.unary(op, right),
            Self::Binary(op) => shape.binary(op, bits()?, right),
        };
        Ok(float_value(shape, result))
    }
}

arithmetic!(i32_op, I32, i32);
arithmetic!(i64_op, I64, i64);

const fn float_value(shape: Float, bits: u64) -> Value {
    match shape {
        Float::Single => Value::F32(low_word(bits)),
        Float::Double => Value::F64(bits),
    }
}

fn compare(
    test: Comparison,
    kind: Integer,
    mut pop: impl FnMut() -> Result<Value, Trap>,
) -> Result<Value, Trap> {
    let result = match kind {
        Integer::I32 => {
            let b = pop()?.i32()?;
            test.test(pop()?.i32()?, b)
        }
        Integer::U32 => {
            let b = pop()?.i32()?.cast_unsigned();
            test.test(pop()?.i32()?.cast_unsigned(), b)
        }
        Integer::I64 => {
            let b = pop()?.i64()?;
            test.test(pop()?.i64()?, b)
        }
        Integer::U64 => {
            let b = pop()?.i64()?.cast_unsigned();
            test.test(pop()?.i64()?.cast_unsigned(), b)
        }
    };
    Ok(Value::I32(i32::from(result)))
}

pub fn numeric(op: Opcode, mut pop: impl FnMut() -> Result<Value, Trap>) -> Result<Value, Trap> {
    use Comparison::{Eq, Ge, Gt, Le, Lt, Ne};
    use Float::{Double, Single};
    use Integer::{I32, I64, U32, U64};

    Ok(match op {
        op::I32_EQZ => Value::I32(i32::from(pop()?.i32()? == 0)),
        op::I32_EQ => return compare(Eq, I32, pop),
        op::I32_NE => return compare(Ne, I32, pop),
        op::I32_LT_S => return compare(Lt, I32, pop),
        op::I32_LT_U => return compare(Lt, U32, pop),
        op::I32_GT_S => return compare(Gt, I32, pop),
        op::I32_GT_U => return compare(Gt, U32, pop),
        op::I32_LE_S => return compare(Le, I32, pop),
        op::I32_LE_U => return compare(Le, U32, pop),
        op::I32_GE_S => return compare(Ge, I32, pop),
        op::I32_GE_U => return compare(Ge, U32, pop),
        op::I32_CLZ => Value::I32(pop()?.i32()?.leading_zeros().cast_signed()),
        op::I32_CTZ => Value::I32(pop()?.i32()?.trailing_zeros().cast_signed()),
        op::I32_POPCNT => Value::I32(pop()?.i32()?.count_ones().cast_signed()),
        op::I32_ADD => return i32_op(IntBinary::Add, pop),
        op::I32_SUB => return i32_op(IntBinary::Sub, pop),
        op::I32_MUL => return i32_op(IntBinary::Mul, pop),
        op::I32_DIV_S => return i32_op(IntBinary::DivS, pop),
        op::I32_DIV_U => return i32_op(IntBinary::DivU, pop),
        op::I32_REM_S => return i32_op(IntBinary::RemS, pop),
        op::I32_REM_U => return i32_op(IntBinary::RemU, pop),
        op::I32_AND => return i32_op(IntBinary::And, pop),
        op::I32_OR => return i32_op(IntBinary::Or, pop),
        op::I32_XOR => return i32_op(IntBinary::Xor, pop),
        op::I32_SHL => return i32_op(IntBinary::Shl, pop),
        op::I32_SHR_S => return i32_op(IntBinary::ShrS, pop),
        op::I32_SHR_U => return i32_op(IntBinary::ShrU, pop),
        op::I32_ROTL => return i32_op(IntBinary::Rotl, pop),
        op::I32_ROTR => return i32_op(IntBinary::Rotr, pop),
        op::I64_EQZ => Value::I32(i32::from(pop()?.i64()? == 0)),
        op::I64_EQ => return compare(Eq, I64, pop),
        op::I64_NE => return compare(Ne, I64, pop),
        op::I64_LT_S => return compare(Lt, I64, pop),
        op::I64_LT_U => return compare(Lt, U64, pop),
        op::I64_GT_S => return compare(Gt, I64, pop),
        op::I64_GT_U => return compare(Gt, U64, pop),
        op::I64_LE_S => return compare(Le, I64, pop),
        op::I64_LE_U => return compare(Le, U64, pop),
        op::I64_GE_S => return compare(Ge, I64, pop),
        op::I64_GE_U => return compare(Ge, U64, pop),
        op::I64_CLZ => Value::I64(i64::from(pop()?.i64()?.leading_zeros())),
        op::I64_CTZ => Value::I64(i64::from(pop()?.i64()?.trailing_zeros())),
        op::I64_POPCNT => Value::I64(i64::from(pop()?.i64()?.count_ones())),
        op::I64_ADD => return i64_op(IntBinary::Add, pop),
        op::I64_SUB => return i64_op(IntBinary::Sub, pop),
        op::I64_MUL => return i64_op(IntBinary::Mul, pop),
        op::I64_DIV_S => return i64_op(IntBinary::DivS, pop),
        op::I64_DIV_U => return i64_op(IntBinary::DivU, pop),
        op::I64_REM_S => return i64_op(IntBinary::RemS, pop),
        op::I64_REM_U => return i64_op(IntBinary::RemU, pop),
        op::I64_AND => return i64_op(IntBinary::And, pop),
        op::I64_OR => return i64_op(IntBinary::Or, pop),
        op::I64_XOR => return i64_op(IntBinary::Xor, pop),
        op::I64_SHL => return i64_op(IntBinary::Shl, pop),
        op::I64_SHR_S => return i64_op(IntBinary::ShrS, pop),
        op::I64_SHR_U => return i64_op(IntBinary::ShrU, pop),
        op::I64_ROTL => return i64_op(IntBinary::Rotl, pop),
        op::I64_ROTR => return i64_op(IntBinary::Rotr, pop),
        op::F32_EQ => return FloatOp::Compare(Eq).apply(Single, pop),
        op::F32_NE => return FloatOp::Compare(Ne).apply(Single, pop),
        op::F32_LT => return FloatOp::Compare(Lt).apply(Single, pop),
        op::F32_GT => return FloatOp::Compare(Gt).apply(Single, pop),
        op::F32_LE => return FloatOp::Compare(Le).apply(Single, pop),
        op::F32_GE => return FloatOp::Compare(Ge).apply(Single, pop),
        op::F32_ABS => return FloatOp::Abs.apply(Single, pop),
        op::F32_NEG => return FloatOp::Neg.apply(Single, pop),
        op::F32_CEIL => return FloatOp::Unary(Unary::Ceil).apply(Single, pop),
        op::F32_FLOOR => return FloatOp::Unary(Unary::Floor).apply(Single, pop),
        op::F32_TRUNC => return FloatOp::Unary(Unary::Trunc).apply(Single, pop),
        op::F32_NEAREST => return FloatOp::Unary(Unary::Nearest).apply(Single, pop),
        op::F32_SQRT => return FloatOp::Unary(Unary::Sqrt).apply(Single, pop),
        op::F32_ADD => return FloatOp::Binary(Binary::Add).apply(Single, pop),
        op::F32_SUB => return FloatOp::Binary(Binary::Sub).apply(Single, pop),
        op::F32_MUL => return FloatOp::Binary(Binary::Mul).apply(Single, pop),
        op::F32_DIV => return FloatOp::Binary(Binary::Div).apply(Single, pop),
        op::F32_MIN => return FloatOp::Binary(Binary::Min).apply(Single, pop),
        op::F32_MAX => return FloatOp::Binary(Binary::Max).apply(Single, pop),
        op::F32_COPYSIGN => return FloatOp::CopySign.apply(Single, pop),
        op::F32_CONVERT_I32_S => to_float(Single, ExactInteger::I32(pop()?.i32()?)),
        op::F32_CONVERT_I32_U => to_float(Single, ExactInteger::U32(pop()?.i32()?.cast_unsigned())),
        op::F32_CONVERT_I64_S => to_float(Single, ExactInteger::I64(pop()?.i64()?)),
        op::F32_CONVERT_I64_U => to_float(Single, ExactInteger::U64(pop()?.i64()?.cast_unsigned())),
        op::F64_EQ => return FloatOp::Compare(Eq).apply(Double, pop),
        op::F64_NE => return FloatOp::Compare(Ne).apply(Double, pop),
        op::F64_LT => return FloatOp::Compare(Lt).apply(Double, pop),
        op::F64_GT => return FloatOp::Compare(Gt).apply(Double, pop),
        op::F64_LE => return FloatOp::Compare(Le).apply(Double, pop),
        op::F64_GE => return FloatOp::Compare(Ge).apply(Double, pop),
        op::F64_ABS => return FloatOp::Abs.apply(Double, pop),
        op::F64_NEG => return FloatOp::Neg.apply(Double, pop),
        op::F64_CEIL => return FloatOp::Unary(Unary::Ceil).apply(Double, pop),
        op::F64_FLOOR => return FloatOp::Unary(Unary::Floor).apply(Double, pop),
        op::F64_TRUNC => return FloatOp::Unary(Unary::Trunc).apply(Double, pop),
        op::F64_NEAREST => return FloatOp::Unary(Unary::Nearest).apply(Double, pop),
        op::F64_SQRT => return FloatOp::Unary(Unary::Sqrt).apply(Double, pop),
        op::F64_ADD => return FloatOp::Binary(Binary::Add).apply(Double, pop),
        op::F64_SUB => return FloatOp::Binary(Binary::Sub).apply(Double, pop),
        op::F64_MUL => return FloatOp::Binary(Binary::Mul).apply(Double, pop),
        op::F64_DIV => return FloatOp::Binary(Binary::Div).apply(Double, pop),
        op::F64_MIN => return FloatOp::Binary(Binary::Min).apply(Double, pop),
        op::F64_MAX => return FloatOp::Binary(Binary::Max).apply(Double, pop),
        op::F64_COPYSIGN => return FloatOp::CopySign.apply(Double, pop),
        op::F64_CONVERT_I32_S => to_float(Double, ExactInteger::I32(pop()?.i32()?)),
        op::F64_CONVERT_I32_U => to_float(Double, ExactInteger::U32(pop()?.i32()?.cast_unsigned())),
        op::F64_CONVERT_I64_S => to_float(Double, ExactInteger::I64(pop()?.i64()?)),
        op::F64_CONVERT_I64_U => to_float(Double, ExactInteger::U64(pop()?.i64()?.cast_unsigned())),
        op::I32_WRAP_I64 => Value::I32(low_word(pop()?.i64()?.cast_unsigned()).cast_signed()),
        op::I64_EXTEND_I32_S => Value::I64(i64::from(pop()?.i32()?)),
        op::I64_EXTEND_I32_U => Value::I64(i64::from(pop()?.i32()?.cast_unsigned())),
        op::F32_DEMOTE_F64 => Value::F32(low_word(Single.encode(pop()?.f64()?))),
        op::F64_PROMOTE_F32 => Value::F64(Double.encode(f64::from(pop()?.f32()?))),
        op::I32_REINTERPRET_F32 => Value::I32(pop()?.f32()?.to_bits().cast_signed()),
        op::I64_REINTERPRET_F64 => Value::I64(pop()?.f64()?.to_bits().cast_signed()),
        op::F32_REINTERPRET_I32 => Value::F32(pop()?.i32()?.cast_unsigned()),
        op::F64_REINTERPRET_I64 => Value::F64(pop()?.i64()?.cast_unsigned()),
        op::I32_EXTEND8_S => {
            let [byte, ..] = pop()?.i32()?.to_le_bytes();
            Value::I32(i32::from(byte.cast_signed()))
        }
        op::I32_EXTEND16_S => {
            let [lo, hi, ..] = pop()?.i32()?.to_le_bytes();
            Value::I32(i32::from(i16::from_le_bytes([lo, hi])))
        }
        op::I64_EXTEND8_S => {
            let [byte, ..] = pop()?.i64()?.to_le_bytes();
            Value::I64(i64::from(byte.cast_signed()))
        }
        op::I64_EXTEND16_S => {
            let [lo, hi, ..] = pop()?.i64()?.to_le_bytes();
            Value::I64(i64::from(i16::from_le_bytes([lo, hi])))
        }
        op::I64_EXTEND32_S => Value::I64(i64::from(
            low_word(pop()?.i64()?.cast_unsigned()).cast_signed(),
        )),
        op::I32_TRUNC_F32_S => Value::I32(i32::trunc(f64::from(pop()?.f32()?))?),
        op::I32_TRUNC_F32_U => Value::I32(u32::trunc(f64::from(pop()?.f32()?))?.cast_signed()),
        op::I32_TRUNC_F64_S => Value::I32(i32::trunc(pop()?.f64()?)?),
        op::I32_TRUNC_F64_U => Value::I32(u32::trunc(pop()?.f64()?)?.cast_signed()),
        op::I64_TRUNC_F32_S => Value::I64(i64::trunc(f64::from(pop()?.f32()?))?),
        op::I64_TRUNC_F32_U => Value::I64(u64::trunc(f64::from(pop()?.f32()?))?.cast_signed()),
        op::I64_TRUNC_F64_S => Value::I64(i64::trunc(pop()?.f64()?)?),
        op::I64_TRUNC_F64_U => Value::I64(u64::trunc(pop()?.f64()?)?.cast_signed()),
        op::I32_TRUNC_SAT_F32_S => Value::I32(i32::trunc_sat(f64::from(pop()?.f32()?))),
        op::I32_TRUNC_SAT_F32_U => {
            Value::I32(u32::trunc_sat(f64::from(pop()?.f32()?)).cast_signed())
        }
        op::I32_TRUNC_SAT_F64_S => Value::I32(i32::trunc_sat(pop()?.f64()?)),
        op::I32_TRUNC_SAT_F64_U => Value::I32(u32::trunc_sat(pop()?.f64()?).cast_signed()),
        op::I64_TRUNC_SAT_F32_S => Value::I64(i64::trunc_sat(f64::from(pop()?.f32()?))),
        op::I64_TRUNC_SAT_F32_U => {
            Value::I64(u64::trunc_sat(f64::from(pop()?.f32()?)).cast_signed())
        }
        op::I64_TRUNC_SAT_F64_S => Value::I64(i64::trunc_sat(pop()?.f64()?)),
        op::I64_TRUNC_SAT_F64_U => Value::I64(u64::trunc_sat(pop()?.f64()?).cast_signed()),
        _ if op.between(op::I8X16_SWIZZLE, op::I32X4_RELAXED_DOT_I8X16_I7X16_ADD_S) => {
            return willclimb_simd::execute(op, pop);
        }
        _ => return Err(Trap::InvalidState),
    })
}

fn to_float(shape: Float, integer: ExactInteger) -> Value {
    float_value(shape, shape.convert(integer))
}
