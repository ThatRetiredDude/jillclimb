#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_value::{ExportId, ObjectId, PrivateId, Value};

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

/// Zero cannot name a class private declaration. Optional handles stay
/// one word wide without sacrificing the highest valid record index.
#[test]
fn private_handle_bounds() {
    assert_eq!(size_of::<Option<PrivateId>>(), 4);
    assert_eq!(PrivateId::new(0), None);
    assert_eq!(PrivateId::new(u32::MAX).unwrap().index(), u32::MAX);
}

/// Live export links are optional without increasing the index width.
#[test]
fn export_handle_bounds() {
    assert_eq!(size_of::<Option<ExportId>>(), 4);
    assert_eq!(ExportId::new(0), None);
    assert_eq!(ExportId::new(u32::MAX).unwrap().index(), u32::MAX);
}

/// Each nonnumeric storage identity agrees across all three comparisons.
#[test]
fn storage_relations() {
    use jillclimb_value::{BigIntId, BigIntSpace, StringId, SymbolId};

    let values = [
        Value::Undefined,
        Value::Null,
        Value::Boolean(false),
        Value::Boolean(true),
        Value::Number(f64::INFINITY),
        Value::Number(f64::NEG_INFINITY),
        Value::String(StringId::new(0)),
        Value::String(StringId::new(1)),
        Value::Object(ObjectId::new(0)),
        Value::Object(ObjectId::new(1)),
        Value::Symbol(SymbolId::new(0)),
        Value::Symbol(SymbolId::new(1)),
        Value::BigInt(BigIntId::ZERO),
        Value::BigInt(BigIntSpace::fresh().unwrap().id(1)),
        Value::BigInt(BigIntSpace::fresh().unwrap().id(1)),
    ];
    for (i, &left) in values.iter().enumerate() {
        for (j, &right) in values.iter().enumerate() {
            assert_eq!(left == right, i == j);
            assert_eq!(left.same_value(right), i == j);
            assert_eq!(left.same_value_zero(right), i == j);
        }
    }
}
