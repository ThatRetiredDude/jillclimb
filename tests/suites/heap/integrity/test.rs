#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{Heap, Integrity, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, ObjectMethod};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

/// Sealing preserves writable data and leaves inherited properties alone.
/// Freezing includes symbols and retains accessor identity without a call.
#[test]
fn own_attributes() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 12, 1)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let key = PropertyKey::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
    let data = Descriptor {
        enumerable: false,
        ..Descriptor::data(Value::Null)
    };
    for id in [parent, object] {
        assert!(
            heap.define(&Local, &mut budget, id, key, data.into())
                .unwrap()
        );
    }
    let function = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Object(ObjectMethod::Is)),
            None,
        )
        .unwrap();
    let name = PropertyKey::String(heap.intern_str(&Local, &mut budget, "a").unwrap());
    let accessor = Descriptor {
        kind: Kind::Accessor {
            get: None,
            set: Some(function),
        },
        ..data
    };
    assert!(
        heap.define(&Local, &mut budget, object, name, accessor.into())
            .unwrap()
    );
    for level in [Integrity::Sealed, Integrity::Frozen] {
        heap.set_integrity(&Local, &mut budget, object, level)
            .unwrap();
        assert!(
            heap.test_integrity(&Local, &mut budget, object, level)
                .unwrap()
        );
        assert!(
            heap.test_integrity(&Local, &mut budget, object, Integrity::Sealed)
                .unwrap()
        );
        assert_eq!(
            heap.test_integrity(&Local, &mut budget, object, Integrity::Frozen)
                .unwrap(),
            level == Integrity::Frozen
        );
        assert!(!heap.delete(&Local, &mut budget, object, key).unwrap());
    }
    assert!(
        !heap
            .define(
                &Local,
                &mut budget,
                object,
                key,
                Partial::value(Value::Boolean(true))
            )
            .unwrap()
    );
    let accessor = heap
        .own(&Local, &mut budget, object, name)
        .unwrap()
        .unwrap();
    assert!(!accessor.enumerable && !accessor.configurable);
    assert!(matches!(accessor.kind, Kind::Accessor { set: Some(id), .. } if id == function));
    assert!(heap.extensible(parent).unwrap());
    assert!(heap.delete(&Local, &mut budget, parent, key).unwrap());
}

/// A sparse array has an own length even without any stored properties.
/// A deleted element must stay deleted regardless of integrity level.
#[test]
fn virtual_array_length() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 5, 1)).unwrap();
    let array = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "0").unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            array,
            key,
            Descriptor::data(Value::Null).into()
        )
        .unwrap()
    );
    assert!(heap.delete(&Local, &mut budget, array, key).unwrap());
    heap.prevent_extensions(&Local, &mut budget, array).unwrap();
    assert!(
        heap.test_integrity(&Local, &mut budget, array, Integrity::Sealed)
            .unwrap()
    );
    assert!(
        !heap
            .test_integrity(&Local, &mut budget, array, Integrity::Frozen)
            .unwrap()
    );
    heap.set_integrity(&Local, &mut budget, array, Integrity::Frozen)
        .unwrap();
    assert!(
        heap.test_integrity(&Local, &mut budget, array, Integrity::Frozen)
            .unwrap()
    );
    assert!(heap.own(&Local, &mut budget, array, key).unwrap().is_none());
    assert_eq!(
        heap.kind(array).unwrap(),
        ObjectKind::Array {
            length: 1,
            writable: false
        }
    );
}

fn fixture(policy: &Policy) -> (Budget, Heap<Local>, ObjectId, [PropertyKey; 2]) {
    let mut heap = Heap::new();
    let mut budget = Budget::new(policy);
    ready(heap.reserve(&Local, &mut budget, 5, 0)).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let keys = [0, 1].map(|_| {
        let key = PropertyKey::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
        assert!(
            heap.define(
                &Local,
                &mut budget,
                object,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
        key
    });
    (budget, heap, object, keys)
}

/// Every insufficient fuel allowance leaves all attributes unchanged.
/// A batch cannot seal an object published before the batch.
#[test]
fn atomic_freeze() {
    let mut policy = Policy::permissive();
    let (mut budget, mut heap, object, _) = fixture(&policy);
    let start = budget.used(Resource::Fuel);
    heap.set_integrity(&Local, &mut budget, object, Integrity::Frozen)
        .unwrap();
    let end = budget.used(Resource::Fuel);
    for allowance in start..=end {
        policy.set(Resource::Fuel, Limit::Finite(allowance));
        let (mut budget, mut heap, object, keys) = fixture(&policy);
        let result = heap.set_integrity(&Local, &mut budget, object, Integrity::Frozen);
        let failed = allowance < end;
        if failed {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        } else {
            result.unwrap();
        }
        assert_eq!(heap.extensible(object).unwrap(), failed);
        let mut inspection = Budget::new(&Policy::default());
        for key in keys {
            let property = heap
                .own(&Local, &mut inspection, object, key)
                .unwrap()
                .unwrap();
            assert_eq!(property.configurable, failed);
            assert!(matches!(property.kind, Kind::Data { writable, .. } if writable == failed));
        }
        assert!(matches!(
            heap.batch()
                .set_integrity(&Local, &mut inspection, object, Integrity::Sealed),
            Err(Fault::InvalidState)
        ));
    }
}
