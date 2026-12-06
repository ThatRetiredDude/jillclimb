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
