//! Primitive conversions that need neither guest storage nor guest calls.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_policy::Fault;
use jillclimb_value::Value;

/// Callers with a heap must check objects for `[[IsHTMLDDA]]`.
pub fn to_boolean<E>(value: Value) -> Result<bool, Fault<E>> {
    match value {
        Value::Undefined | Value::Null => Ok(false),
        Value::Boolean(boolean) => Ok(boolean),
        Value::Number(number) => Ok(!number.is_nan() && number != 0.0),
        Value::Object(_) | Value::Symbol(_) => Ok(true),
        Value::String(_) | Value::BigInt(_) => Err(Fault::Unsupported),
    }
}

pub fn to_number<E>(value: Value) -> Result<f64, Fault<E>> {
    match value {
        Value::Undefined => Ok(f64::NAN),
        Value::Null => Ok(0.0),
        Value::Boolean(boolean) => Ok(f64::from(u8::from(boolean))),
        Value::Number(number) => Ok(number),
        Value::String(_) | Value::Object(_) | Value::Symbol(_) | Value::BigInt(_) => {
            Err(Fault::Unsupported)
        }
    }
}
