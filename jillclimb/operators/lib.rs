//! ECMAScript primitive operators that do not require a heap.
#![no_std]
#![forbid(unsafe_code)]

use binary::to_int32;
use bytecode::{BinaryOp, UnaryOp};
use policy::Fault;
use value::Value;

pub fn unary<E>(op: UnaryOp, value: Value) -> Result<Value, Fault<E>> {
    match op {
        UnaryOp::Void => Ok(Value::Undefined),
        UnaryOp::Not => Ok(Value::Boolean(!to_boolean(value)?)),
        UnaryOp::Plus => Ok(number(to_number(value)?)),
        UnaryOp::Minus => Ok(number(-to_number(value)?)),
        UnaryOp::BitNot => Ok(number(f64::from(!to_int32(to_number(value)?)))),
        UnaryOp::Typeof => Err(Fault::Unsupported),
        _ => Err(Fault::InvalidState),
    }
}

pub fn binary<E>(op: BinaryOp, left: Value, right: Value) -> Result<Value, Fault<E>> {
    let left = to_number(left)?;
    let right = to_number(right)?;
    let result = match op {
        BinaryOp::Add => left + right,
        BinaryOp::Subtract => left - right,
        BinaryOp::Multiply => left * right,
        BinaryOp::Divide => left / right,
        BinaryOp::Remainder => left % right,
        BinaryOp::StrictEqual
        | BinaryOp::StrictNotEqual
        | BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::Less
        | BinaryOp::LessEqual
        | BinaryOp::Greater
        | BinaryOp::GreaterEqual
        | BinaryOp::BitAnd
        | BinaryOp::BitOr
        | BinaryOp::BitXor
        | BinaryOp::LeftShift
        | BinaryOp::RightShift
        | BinaryOp::UnsignedRightShift
        | BinaryOp::Exponentiate
        | BinaryOp::In
        | BinaryOp::InstanceOf => return Err(Fault::Unsupported),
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
