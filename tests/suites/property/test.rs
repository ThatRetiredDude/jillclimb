#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_property::{ArrayIndex, Change, Descriptor, Kind, Partial, array_index};
use jillclimb_value::{ObjectId, Value};

fn without_comparison(update: Partial, current: Descriptor) -> Option<Descriptor> {
    update
        .apply::<()>(Some(current), false, |_, _| panic!("unexpected SameValue"))
        .unwrap()
}

/// Empty descriptors create a non-writable property unless extensions are prohibited.
#[test]
fn creation_defaults() {
    for extensible in [false, true] {
        let result = Partial::default()
            .apply::<()>(None, extensible, |_, _| panic!())
            .unwrap();
        if extensible {
            assert!(matches!(
                result,
                Some(Descriptor {
                    configurable: false,
                    enumerable: false,
                    kind: Kind::Data {
                        value: Value::Undefined,
                        writable: false
                    },
                })
            ));
        } else {
            assert!(result.is_none());
        }
    }
}

/// Configurable properties can change kind on non-extensible objects.
/// Only common attributes carry over.
#[test]
fn conversion() {
    let current = Descriptor::data(Value::Null);
    let id = ObjectId::new(1);
    let change = Partial {
        change: Change::Getter(Some(id)),
        ..Partial::default()
    };
    let accessor = without_comparison(change, current).unwrap();
    assert!(
        matches!(accessor.kind, Kind::Accessor { get: Some(actual), set: None } if actual == id)
    );
    let data = without_comparison(Partial::value(Value::Null), accessor).unwrap();
    assert!(data.configurable && data.enumerable);
    assert!(matches!(
        data.kind,
        Kind::Data {
            value: Value::Null,
            writable: false
        }
    ));
}

/// Absent accessor fields preserve their values. Explicit undefined clears a
/// configurable getter and cannot replace a non-configurable one.
#[test]
fn accessors() {
    let get = Some(ObjectId::new(1));
    let set = Some(ObjectId::new(2));
    let mut current = Descriptor {
        configurable: false,
        enumerable: true,
        kind: Kind::Accessor { get, set },
    };
    let clear = Partial {
        change: Change::Getter(None),
        ..Partial::default()
    };
    assert!(without_comparison(clear, current).is_none());
    assert!(without_comparison(Partial::value(Value::Undefined), current).is_none());
    assert!(without_comparison(Partial::from(current), current).is_some());
    current.configurable = true;
    let changed = without_comparison(clear, current).unwrap();
    assert!(matches!(changed.kind, Kind::Accessor { get: None, set: actual } if actual == set));
}

/// A non-configurable writable property may change value and become
/// non-writable together, but its other attributes cannot change.
#[test]
fn lock_data() {
    let current = Descriptor {
        configurable: false,
        ..Descriptor::data(Value::Null)
    };
    let lock = Partial {
        change: Change::Data {
            value: Value::Boolean(true),
            writable: Some(false),
        },
        ..Partial::default()
    };
    let locked = without_comparison(lock, current).unwrap();
    assert!(matches!(
        locked.kind,
        Kind::Data {
            value: Value::Boolean(true),
            writable: false
        }
    ));
    for change in [
        Partial {
            configurable: Some(true),
            ..lock
        },
        Partial {
            enumerable: Some(false),
            ..lock
        },
        Partial {
            change: Change::Setter(None),
            ..lock
        },
    ] {
        assert!(without_comparison(change, current).is_none());
        assert!(without_comparison(change, locked).is_none());
    }
    assert!(without_comparison(Partial::from(current), locked).is_none());
}

/// A frozen property retains its exact NaN payload across a successful
/// `SameValue` comparison. Refusal or cancellation does not publish a new value.
#[test]
fn frozen_identity() {
    let nan = f64::from_bits(0x7ff8_0000_0000_0012);
    let current = Partial::value(Value::Number(nan)).complete();
    let change = Partial::value(Value::Number(f64::NAN));
    let result = change
        .apply::<()>(Some(current), false, |_, _| Ok(true))
        .unwrap()
        .unwrap();
    let Kind::Data {
        value: Value::Number(actual),
        ..
    } = result.kind
    else {
        panic!("expected a number");
    };
    assert_eq!(actual.to_bits(), nan.to_bits());
    assert_eq!(
        change
            .apply(Some(current), true, |_, _| Err("cancelled"))
            .unwrap_err(),
        "cancelled"
    );

    let zero = Partial::value(Value::Number(0.0)).complete();
    let result = Partial::value(Value::Number(-0.0))
        .apply::<()>(Some(zero), true, |next, old| {
            let (Value::Number(a), Value::Number(b)) = (next, old) else {
                panic!()
            };
            Ok(a.to_bits() == b.to_bits())
        })
        .unwrap();
    assert!(result.is_none());
}

/// A valid length can exceed the largest index. Neither direction of
/// enumeration may invent an element at that length.
#[test]
fn index_limits() {
    assert_eq!(ArrayIndex::new(0), Some(ArrayIndex::ZERO));
    assert_eq!(ArrayIndex::new(u32::MAX), None);
    assert_eq!(ArrayIndex::below(0).next_back(), None);
    assert_eq!(ArrayIndex::below(1).next(), Some(ArrayIndex::ZERO));
    let last = ArrayIndex::below(u32::MAX).next_back().unwrap();
    assert_eq!(last.get(), u32::MAX - 1);
    assert_eq!(last.required_length(), u32::MAX);
}

/// Numeric key ordering applies only to canonical unsigned array indices.
#[test]
fn canonical_indices() {
    for (key, expected) in [("0", 0), ("12", 12), ("4294967294", u32::MAX - 1)] {
        let index = array_index(&key.encode_utf16().collect::<Vec<_>>()).unwrap();
        assert_eq!(index.get(), expected);
        assert_eq!(index.required_length(), expected + 1);
    }
    for key in [
        "",
        "00",
        "012",
        "-0",
        "+1",
        "1e0",
        "1.0",
        " 1",
        "２",
        "4294967295",
        "4294967296",
        "10000000000",
    ] {
        assert_eq!(array_index(&key.encode_utf16().collect::<Vec<_>>()), None);
    }
    assert_eq!(array_index(&[0xd800]), None);
}
