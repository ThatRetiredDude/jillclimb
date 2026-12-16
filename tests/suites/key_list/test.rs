//! Key identity and ordering for internal Reflect results.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_heap::{KeyBuilder, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_key_list::{Array, List};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{PropertyKey, Value};

/// Distinct symbols can have the same description. A trap's numeric
/// strings need not be sorted, and symbols can appear anywhere.
#[test]
fn identity_and_order() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let name = heap.intern_str(&Local, &mut budget, "3").unwrap();
    let first = PropertyKey::Symbol(heap.create_symbol(&Local, &mut budget, Some(name)).unwrap());
    let second = PropertyKey::Symbol(heap.create_symbol(&Local, &mut budget, Some(name)).unwrap());
    let zero = PropertyKey::String(heap.intern_str(&Local, &mut budget, "0").unwrap());
    let entries = [first, PropertyKey::String(name), second, zero];
    let mut builder = KeyBuilder::begin(&Local, &mut budget, &mut heap).unwrap();
    for key in entries {
        ready(builder.push(&Local, &mut budget, &mut heap, key)).unwrap();
    }
    let list = ready(List::distinct(
        &Local,
        &mut budget,
        &mut heap,
        builder.keys(),
    ))
    .unwrap()
    .unwrap();
    assert_eq!(list.length(), 4);
    assert!(
        list.match_key(&Local, &mut budget, &mut heap, second)
            .unwrap()
    );
    let array = ready(list.publish(&Local, &mut budget, &mut heap)).unwrap();
    assert_eq!(
        heap.prototype(array).unwrap(),
        Some(heap.intrinsic(Intrinsic::ArrayPrototype).unwrap())
    );
    let mut cursor = Array::new(&heap, Value::Object(array)).unwrap();
    assert_eq!(cursor.length(), 4);
    let excluded = [second.value(), Value::String(name)];
    let mut captured = ready(cursor.capture(&Local, &mut budget, &mut heap, &excluded)).unwrap();
    for key in [first, zero] {
        assert_eq!(
            captured.next(&Local, &mut budget, &heap).unwrap(),
            Some(key)
        );
    }
    assert_eq!(captured.next(&Local, &mut budget, &heap).unwrap(), None);
    captured.release(&mut budget, &mut heap).unwrap();
    list.keys().check(&heap).unwrap();
    for key in entries {
        assert_eq!(cursor.next(&Local, &mut budget, &heap).unwrap(), Some(key));
    }
    assert_eq!(cursor.next(&Local, &mut budget, &heap).unwrap(), None);
    ready(builder.push(&Local, &mut budget, &mut heap, first)).unwrap();
    assert!(
        ready(List::distinct(
            &Local,
            &mut budget,
            &mut heap,
            builder.keys()
        ))
        .unwrap()
        .is_none()
    );
    assert!(matches!(
        ready(list.publish(&Local, &mut budget, &mut heap)),
        Err(Fault::InvalidState)
    ));
    list.keys().release(&mut budget, &mut heap).unwrap();
    assert!(!heap.has_work());
}

/// A hole, accessor, or non-key in a private Reflect result cannot cause
/// guest calls or inject a default value. The cursor stays on that element.
#[test]
fn invalid_internal_elements() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    assert!(PropertyKey::from_value(Value::Number(1.0)).is_none());
    assert!(matches!(
        Array::new(&heap, Value::Undefined),
        Err(Fault::InvalidState)
    ));
    let func = heap.intrinsic(Intrinsic::Object).unwrap();
    assert!(matches!(
        Array::new(&heap, Value::Object(func)),
        Err(Fault::InvalidState)
    ));
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let id = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 1,
                writable: true,
            },
            None,
        )
        .unwrap();
    let mut cursor = Array::new(&heap, Value::Object(id)).unwrap();
    assert!(matches!(
        ready(cursor.capture(&Local, &mut budget, &mut heap, &[])),
        Err(Fault::InvalidState)
    ));
    assert!(!heap.has_work());
    assert!(matches!(
        cursor.next(&Local, &mut budget, &heap),
        Err(Fault::InvalidState)
    ));
    let name = heap.intern_str(&Local, &mut budget, "0").unwrap();
    let key = PropertyKey::String(name);
    for desc in [
        Descriptor {
            kind: Kind::Accessor {
                get: Some(func),
                set: None,
            },
            configurable: true,
            enumerable: true,
        },
        Descriptor::data(Value::Null),
    ] {
        assert!(
            heap.define(&Local, &mut budget, id, key, desc.into())
                .unwrap()
        );
        assert!(matches!(
            cursor.next(&Local, &mut budget, &heap),
            Err(Fault::InvalidState)
        ));
    }
    assert!(
        heap.define(
            &Local,
            &mut budget,
            id,
            key,
            Descriptor::data(Value::String(name)).into()
        )
        .unwrap()
    );
    assert_eq!(cursor.next(&Local, &mut budget, &heap).unwrap(), Some(key));
}
