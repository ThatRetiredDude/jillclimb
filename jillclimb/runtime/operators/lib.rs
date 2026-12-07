//! ECMAScript primitive operators that do not require a heap.
#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::mem::discriminant;

use jillclimb_binary::{to_int32, to_uint32};
use jillclimb_bytecode::{BinaryOp, UnaryOp};
use jillclimb_immediate::to_number;
use jillclimb_policy::Fault;
use jillclimb_value::Value;

pub use jillclimb_immediate::to_boolean;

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
    if let Some(result) = direct_equality(op, left, right) {
        return Ok(Value::Boolean(result));
    }
    let left = to_number(left)?;
    let right = to_number(right)?;
    let result = match op {
        BinaryOp::Add => left + right,
        BinaryOp::Subtract => left - right,
        BinaryOp::Multiply => left * right,
        BinaryOp::Divide => left / right,
        BinaryOp::Remainder => left % right,
        BinaryOp::Exponentiate => jillclimb_math::pow(left, right),
        BinaryOp::Equal
        | BinaryOp::NotEqual
        | BinaryOp::Less
        | BinaryOp::LessEqual
        | BinaryOp::Greater
        | BinaryOp::GreaterEqual => {
            return Ok(Value::Boolean(comparison(op, left.partial_cmp(&right))));
        }
        BinaryOp::BitAnd => f64::from(to_int32(left) & to_int32(right)),
        BinaryOp::BitOr => f64::from(to_int32(left) | to_int32(right)),
        BinaryOp::BitXor => f64::from(to_int32(left) ^ to_int32(right)),
        // All three shifts mask the count modulo 32.
        BinaryOp::LeftShift => f64::from(to_int32(left).wrapping_shl(to_uint32(right))),
        BinaryOp::RightShift => f64::from(to_int32(left).wrapping_shr(to_uint32(right))),
        BinaryOp::UnsignedRightShift => f64::from(to_uint32(left).wrapping_shr(to_uint32(right))),
        BinaryOp::StrictEqual | BinaryOp::StrictNotEqual => {
            return Err(Fault::InvalidState);
        }
        BinaryOp::In | BinaryOp::InstanceOf => {
            return Err(Fault::Unsupported);
        }
        _ => return Err(Fault::InvalidState),
    };
    Ok(number(result))
}

/// Equality cases that never invoke a conversion. Canonical string and
/// integer IDs must belong to the same realm.
pub fn direct_equality(op: BinaryOp, left: Value, right: Value) -> Option<bool> {
    if matches!(op, BinaryOp::StrictEqual | BinaryOp::StrictNotEqual) {
        return Some((left == right) == (op == BinaryOp::StrictEqual));
    }
    if !matches!(op, BinaryOp::Equal | BinaryOp::NotEqual) {
        return None;
    }
    let equal = if discriminant(&left) == discriminant(&right) {
        left == right
    } else if matches!(left, Value::Null | Value::Undefined) {
        matches!(right, Value::Null | Value::Undefined)
    } else if matches!(right, Value::Null | Value::Undefined) {
        false
    } else {
        return None;
    };
    Some(equal == (op == BinaryOp::Equal))
}

pub const fn relational(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Less | BinaryOp::LessEqual | BinaryOp::Greater | BinaryOp::GreaterEqual
    )
}

/// Unordered comparisons (NaN or an invalid integer string) only satisfy !=.
pub const fn comparison(op: BinaryOp, order: Option<Ordering>) -> bool {
    match order {
        Some(Ordering::Less) => matches!(
            op,
            BinaryOp::Less | BinaryOp::LessEqual | BinaryOp::NotEqual
        ),
        Some(Ordering::Equal) => matches!(
            op,
            BinaryOp::LessEqual | BinaryOp::GreaterEqual | BinaryOp::Equal
        ),
        Some(Ordering::Greater) => matches!(
            op,
            BinaryOp::Greater | BinaryOp::GreaterEqual | BinaryOp::NotEqual
        ),
        None => matches!(op, BinaryOp::NotEqual),
    }
}

// Floating-point operations may produce an implementation-dependent NaN sign
// or payload. Keep Number results deterministic, preserving both signed zeros.
const fn number(value: f64) -> Value {
    Value::Number(if value.is_nan() { f64::NAN } else { value })
}
