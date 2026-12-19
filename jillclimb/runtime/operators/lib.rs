//! ECMAScript primitive operators that do not require a heap.
#![no_std]

use core::cmp::Ordering;
use core::mem::discriminant;

use jillclimb_binary::{to_int32, to_uint32};
use jillclimb_bytecode::{BinaryKind, BinaryOp, Comparison, NumericOp, UnaryOp};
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
    match op.kind() {
        BinaryKind::Numeric(op) => Ok(numeric(op, to_number(left)?, to_number(right)?)),
        BinaryKind::Compare(op) => {
            if op.loose()
                && let Some(equal) = loose_equality(left, right)
            {
                return Ok(Value::Boolean(equal == (op == Comparison::Equal)));
            }
            Ok(Value::Boolean(comparison(
                op,
                to_number(left)?.partial_cmp(&to_number(right)?),
            )))
        }
        BinaryKind::StrictEqual => Ok(Value::Boolean(left == right)),
        BinaryKind::StrictNotEqual => Ok(Value::Boolean(left != right)),
        BinaryKind::In | BinaryKind::InstanceOf => Err(Fault::Unsupported),
    }
}

pub fn numeric(op: NumericOp, left: f64, right: f64) -> Value {
    let result = match op {
        NumericOp::Add => left + right,
        NumericOp::Subtract => left - right,
        NumericOp::Multiply => left * right,
        NumericOp::Divide => left / right,
        NumericOp::Remainder => left % right,
        NumericOp::Exponentiate => jillclimb_math::pow(left, right),
        NumericOp::BitAnd => f64::from(to_int32(left) & to_int32(right)),
        NumericOp::BitOr => f64::from(to_int32(left) | to_int32(right)),
        NumericOp::BitXor => f64::from(to_int32(left) ^ to_int32(right)),
        // All three shifts mask the count modulo 32.
        NumericOp::LeftShift => f64::from(to_int32(left).wrapping_shl(to_uint32(right))),
        NumericOp::RightShift => f64::from(to_int32(left).wrapping_shr(to_uint32(right))),
        NumericOp::UnsignedRightShift => f64::from(to_uint32(left).wrapping_shr(to_uint32(right))),
    };
    number(result)
}

/// Equality cases that never invoke a conversion. Canonical string and
/// integer IDs must belong to the same realm.
pub fn loose_equality(left: Value, right: Value) -> Option<bool> {
    let equal = if discriminant(&left) == discriminant(&right) {
        left == right
    } else if matches!(left, Value::Null | Value::Undefined) {
        matches!(right, Value::Null | Value::Undefined)
    } else if matches!(right, Value::Null | Value::Undefined) {
        false
    } else {
        return None;
    };
    Some(equal)
}

/// Unordered comparisons (NaN or an invalid integer string) only satisfy !=.
pub const fn comparison(op: Comparison, order: Option<Ordering>) -> bool {
    match op {
        Comparison::Equal => matches!(order, Some(Ordering::Equal)),
        Comparison::NotEqual => !matches!(order, Some(Ordering::Equal)),
        Comparison::Less => matches!(order, Some(Ordering::Less)),
        Comparison::LessEqual => matches!(order, Some(Ordering::Less | Ordering::Equal)),
        Comparison::Greater => matches!(order, Some(Ordering::Greater)),
        Comparison::GreaterEqual => matches!(order, Some(Ordering::Greater | Ordering::Equal)),
    }
}

// Floating-point operations may produce an implementation-dependent NaN sign
// or payload. Keep Number results deterministic, preserving both signed zeros.
const fn number(value: f64) -> Value {
    Value::Number(if value.is_nan() { f64::NAN } else { value })
}
