#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{Heap, Integrity, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, ObjectMethod};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, ParameterId, PropertyKey, Value};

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

/// Only a writable indexed property of a mapped arguments object can alias
/// a parameter. Refusals publish no cell and leave a valid retry possible.
#[test]
fn mapping_requires_a_writable_argument() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&Local, &mut budget, 10, 3)).unwrap();
        let [mapped, ordinary] = [ObjectKind::Arguments { mapped: true }, ObjectKind::Ordinary]
            .map(|kind| heap.create_object(&Local, &mut budget, kind, None).unwrap());
        let index = heap.intern_index(&Local, &mut budget, 1).unwrap();
        let padded = heap.intern_str(&Local, &mut budget, "01").unwrap();
        let key = PropertyKey::String(index);
        let data = Descriptor::data(Value::Null);
        for (owner, name) in [(mapped, padded), (ordinary, index)] {
            assert!(
                heap.define(
                    &Local,
                    &mut budget,
                    owner,
                    PropertyKey::String(name),
                    data.into()
                )
                .unwrap()
            );
        }
        for (owner, name) in [(mapped, padded), (ordinary, index), (mapped, index)] {
            assert!(matches!(
                heap.parameter_map(owner, 1).and_then(|mut map| map.link(
                    &Local,
                    &mut budget,
                    name
                )),
                Err(Fault::InvalidState)
            ));
        }
        for kind in [
            Kind::Accessor {
                get: None,
                set: None,
            },
            Kind::Data {
                value: Value::Null,
                writable: false,
            },
        ] {
            let descriptor = Descriptor { kind, ..data };
            assert!(
                heap.define(&Local, &mut budget, mapped, key, descriptor.into())
                    .unwrap()
            );
            assert!(matches!(
                heap.parameter_map(mapped, 1).and_then(|mut map| map.link(
                    &Local,
                    &mut budget,
                    index
                )),
                Err(Fault::InvalidState)
            ));
        }
        assert!(
            heap.define(&Local, &mut budget, mapped, key, data.into())
                .unwrap()
        );
        assert!(matches!(
            heap.parameter_map(mapped, 0)
                .and_then(|mut map| map.link(&Local, &mut budget, index)),
            Err(Fault::InvalidState)
        ));
        let wrong_kind = ParameterId::new(ordinary.index()).unwrap();
        assert!(matches!(
            heap.parameter_site(wrong_kind),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.parameter_count(), 0);
        let cell = heap
            .parameter_map(mapped, 7)
            .and_then(|mut map| map.link(&Local, &mut budget, index))
            .unwrap();
        assert_eq!(heap.parameter_count(), 1);
        assert_eq!(heap.parameter(cell).unwrap(), Value::Null);
        heap.set_parameter(&Local, &mut budget, cell, Value::Boolean(true))
            .unwrap();
        heap.set_integrity(&Local, &mut budget, mapped, Integrity::Frozen)
            .unwrap();
        heap.set_parameter(&Local, &mut budget, cell, Value::Undefined)
            .unwrap();
        let site = heap.parameter_site(cell).unwrap();
        assert_eq!((site.scope, site.owner, site.index), (7, mapped, 1));
        for (name, expected) in [(index, Value::Boolean(true)), (padded, Value::Null)] {
            let property = heap
                .own(&Local, &mut budget, mapped, PropertyKey::String(name))
                .unwrap()
                .unwrap();
            assert!(
                matches!(property.kind, Kind::Data { value, writable: false } if value == expected)
            );
        }
    }
}

fn fixture(policy: &Policy) -> (OwnedBudget, OwnedHeap<Local>, ObjectId, [PropertyKey; 2]) {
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
    assert!(matches!(
        heap.batch()
            .set_integrity(&Local, &mut budget, object, Integrity::Sealed),
        Err(Fault::InvalidState)
    ));
    // The rejected seal also spent fuel. Measure the freeze on the
    // same fresh prefix that every cutoff will replay.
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
    }
}
