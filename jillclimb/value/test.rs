#![forbid(unsafe_code)]
#![cfg(test)]

use value::{ObjectId, Value};

/// Register values stay small and require no traversal to destroy, even
/// when the underlying objects reference one another.
#[test]
fn flat_registers() {
    assert_eq!(size_of::<ObjectId>(), 4);
    assert!(size_of::<Value>() <= 16);
    assert!(!std::mem::needs_drop::<Value>());
    assert_eq!(Value::default(), Value::Undefined);
}

/// Copying a numeric value preserves the bit that distinguishes the zeros.
#[test]
fn negative_zero() {
    let original = Value::Number(-0.0);
    let Value::Number(copy) = original else {
        panic!("expected a number");
    };
    assert_eq!(copy.to_bits(), (-0.0_f64).to_bits());
}

/// Descriptor equality and keyed collection equality must agree on all
/// NaNs, including different payloads, but disagree on signed zero.
#[test]
fn equality_relations() {
    let nan = Value::Number(f64::NAN);
    let payload = Value::Number(f64::from_bits(0xfff8_0000_0000_0001));
    assert_ne!(nan, payload);
    assert!(nan.same_value(payload));
    assert!(nan.same_value_zero(payload));
    let zero = Value::Number(0.0);
    let negative = Value::Number(-0.0);
    assert_eq!(zero, negative);
    assert!(!zero.same_value(negative));
    assert!(zero.same_value_zero(negative));
    assert!(!Value::Null.same_value_zero(Value::Undefined));
}
