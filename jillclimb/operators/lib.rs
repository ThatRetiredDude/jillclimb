//! ECMAScript primitive operators that do not require a heap.
#![no_std]
#![forbid(unsafe_code)]

use core::mem::discriminant;

use binary::{to_int32, to_uint32};
use bytecode::{BinaryOp, UnaryOp};
use policy::Fault;
use value::Value;

pub fn unary<E>(op: UnaryOp, value: Value) -> Result<Value, Fault<E>> {
    match op {
        UnaryOp::Void => Ok(Value::Undefined),
        UnaryOp::Not => Ok(Value::Boolean(!to_boolean(value)?)),
        UnaryOp::ToNumeric if matches!(value, Value::BigInt(_)) => Ok(value),
        UnaryOp::Plus | UnaryOp::ToNumeric => Ok(number(to_number(value)?)),
        UnaryOp::Increment => Ok(number(to_number(value)? + 1.0)),
        UnaryOp::Decrement => Ok(number(to_number(value)? - 1.0)),
        UnaryOp::Minus => Ok(number(-to_number(value)?)),
        UnaryOp::BitNot => Ok(number(f64::from(!to_int32(to_number(value)?)))),
        UnaryOp::Typeof => Err(Fault::Unsupported),
        _ => Err(Fault::InvalidState),
    }
}

pub fn binary<E>(op: BinaryOp, left: Value, right: Value) -> Result<Value, Fault<E>> {
    // Value equality is strict equality for canonical string and BigInt IDs
    // in one realm. In particular, NaN differs from itself and the zeros match.
    if matches!(op, BinaryOp::StrictEqual | BinaryOp::StrictNotEqual) {
        return Ok(Value::Boolean(
            (left == right) == (op == BinaryOp::StrictEqual),
        ));
    }
    if matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
        let equal = if discriminant(&left) == discriminant(&right) {
            left == right
        } else if matches!(left, Value::Null | Value::Undefined) {
            matches!(right, Value::Null | Value::Undefined)
        } else if matches!(right, Value::Null | Value::Undefined) {
            false
        } else {
            number(to_number(left)?) == number(to_number(right)?)
        };
        return Ok(Value::Boolean(equal == (op == BinaryOp::Equal)));
    }
    let left = to_number(left)?;
    let right = to_number(right)?;
    let result = match op {
        BinaryOp::Add => left + right,
        BinaryOp::Subtract => left - right,
        BinaryOp::Multiply => left * right,
        BinaryOp::Divide => left / right,
        BinaryOp::Remainder => left % right,
        BinaryOp::Exponentiate => math::pow(left, right),
        BinaryOp::Less => return Ok(Value::Boolean(left < right)),
        BinaryOp::LessEqual => return Ok(Value::Boolean(left <= right)),
        BinaryOp::Greater => return Ok(Value::Boolean(left > right)),
        BinaryOp::GreaterEqual => return Ok(Value::Boolean(left >= right)),
        BinaryOp::BitAnd => f64::from(to_int32(left) & to_int32(right)),
        BinaryOp::BitOr => f64::from(to_int32(left) | to_int32(right)),
        BinaryOp::BitXor => f64::from(to_int32(left) ^ to_int32(right)),
        // All three shifts mask the count modulo 32.
        BinaryOp::LeftShift => f64::from(to_int32(left).wrapping_shl(to_uint32(right))),
        BinaryOp::RightShift => f64::from(to_int32(left).wrapping_shr(to_uint32(right))),
        BinaryOp::UnsignedRightShift => f64::from(to_uint32(left).wrapping_shr(to_uint32(right))),
        BinaryOp::StrictEqual | BinaryOp::StrictNotEqual | BinaryOp::Equal | BinaryOp::NotEqual => {
            return Err(Fault::InvalidState);
        }
        BinaryOp::In | BinaryOp::InstanceOf => {
            return Err(Fault::Unsupported);
        }
        _ => return Err(Fault::InvalidState),
    };
    Ok(number(result))
}

pub fn to_boolean<E>(value: Value) -> Result<bool, Fault<E>> {
    match value {
        Value::Undefined | Value::Null => Ok(false),
        Value::Boolean(boolean) => Ok(boolean),
        Value::Number(value) => Ok(!value.is_nan() && value != 0.0),
        Value::Object(_) | Value::Symbol(_) => Ok(true),
        Value::String(_) | Value::BigInt(_) => Err(Fault::Unsupported),
    }
}

fn to_number<E>(value: Value) -> Result<f64, Fault<E>> {
    match value {
        Value::Undefined => Ok(f64::NAN),
        Value::Null => Ok(0.0),
        Value::Boolean(boolean) => Ok(f64::from(u8::from(boolean))),
        Value::Number(value) => Ok(value),
        // TODO(anp) Delegate these conversions to the heap-aware dispatcher.
        Value::String(_) | Value::Object(_) | Value::Symbol(_) | Value::BigInt(_) => {
            Err(Fault::Unsupported)
        }
    }
}

// Floating-point operations may produce an implementation-dependent NaN sign
// or payload. Keep Number results deterministic, preserving both signed zeros.
const fn number(value: f64) -> Value {
    Value::Number(if value.is_nan() { f64::NAN } else { value })
}
