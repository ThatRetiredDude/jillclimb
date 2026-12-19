#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, IteratorField, WellKnownSymbol};
use jillclimb_iterator_result::{SLOTS, UNITS, create, result};
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy, Resource};
use jillclimb_property::Kind;
use jillclimb_value::{ObjectId, PropertyKey, StringId, Value};

fn setup(policy: &Policy, units: usize) -> (OwnedHeap<Local>, OwnedBudget, ObjectId) {
    let mut heap = OwnedHeap::<Local>::new();
    let mut budget = Budget::new(policy);
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1 + SLOTS;
    ready(heap.reserve(&Local, &mut budget, slots, units)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let prototype = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::ObjectPrototype, prototype)
        .unwrap();
    (heap, budget, prototype)
}

/// Insufficient storage for the last name rolls back the first property
/// and object. Retrying yields ordinary, independently mutable properties.
#[test]
fn result_transaction() {
    let (mut heap, mut budget, prototype) = setup(&Policy::default(), UNITS - 1);
    let payload = Value::Object(prototype);
    assert!(matches!(
        create(&Local, &mut budget, &mut heap, payload, false),
        Err(Fault::Capacity)
    ));
    assert!(
        heap.find(&Local, &mut budget, &b"value".map(u16::from))
            .unwrap()
            .is_none()
    );
    ready(heap.reserve(&Local, &mut budget, SLOTS, UNITS)).unwrap();
    let object = create(&Local, &mut budget, &mut heap, payload, false).unwrap();
    assert_eq!(heap.prototype(object).unwrap(), Some(prototype));
    for (name, expected) in [("value", payload), ("done", Value::Boolean(false))] {
        let units = name.encode_utf16().collect::<Vec<_>>();
        let key = heap.find(&Local, &mut budget, &units).unwrap().unwrap();
        let descriptor = heap
            .own(&Local, &mut budget, object, PropertyKey::String(key))
            .unwrap()
            .unwrap();
        assert!(descriptor.enumerable && descriptor.configurable);
        assert!(matches!(descriptor.kind, Kind::Data {value,writable:true} if value == expected));
    }
}

/// A forged payload cannot name the object or key about to be allocated.
#[test]
fn reject_forward_handles() {
    let (mut heap, mut budget, prototype) = setup(&Policy::default(), UNITS);
    for forged in [
        Value::Object(ObjectId::new(prototype.index() + 1)),
        Value::String(StringId::new(prototype.index() + 2)),
    ] {
        assert!(matches!(
            create(&Local, &mut budget, &mut heap, forged, false),
            Err(Fault::InvalidState)
        ));
    }
    let result = create(&Local, &mut budget, &mut heap, Value::Null, true).unwrap();
    assert_eq!(result.index(), prototype.index() + 1);
}

/// A heap with the bootstrap spellings needs only three slots per result.
/// No UTF-16 scratch may be required when the string store is full.
#[test]
fn retained_names() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut heap, mut budget, _) = setup(&policy, UNITS);
        let name = heap
            .intern(&Local, &mut budget, IteratorField::Value.units())
            .unwrap();
        let done = heap
            .intern(&Local, &mut budget, IteratorField::Done.units())
            .unwrap();
        let payload = Value::String(done);
        let object = create(&Local, &mut budget, &mut heap, payload, false).unwrap();
        for (id, expected) in [(name, payload), (done, Value::Boolean(false))] {
            let descriptor = heap
                .own(&Local, &mut budget, object, PropertyKey::String(id))
                .unwrap()
                .unwrap();
            assert!(matches!(descriptor.kind, Kind::Data {value, ..} if value == expected));
        }
    }
}

/// Standalone results reserve exactly the names still missing.
/// Any subset of retained names must fit in the same final allocation.
#[test]
fn standalone_storage() {
    for policy in [Policy::default(), Policy::permissive()] {
        for existing in [
            &[][..],
            &[IteratorField::Value],
            &[IteratorField::Done],
            &IteratorField::RESULTS,
        ] {
            let (mut heap, mut budget, proto) = setup(&policy, UNITS);
            for field in existing {
                heap.intern(&Local, &mut budget, field.units()).unwrap();
            }
            let expected = budget.used(Resource::MemoryBytes);
            let payload = Value::Object(proto);
            let value = ready(result(&Local, &mut budget, &mut heap, payload, true)).unwrap();
            assert!(matches!(value, Value::Object(_)));
            assert_eq!(budget.used(Resource::MemoryBytes), expected);
        }
    }
}
