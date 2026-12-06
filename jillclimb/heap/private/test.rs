#![forbid(unsafe_code)]
#![cfg(test)]

use heap::{Heap, Integrity, ObjectKind, PrivateElement, PrivateSet};
use heap_test_host::{Local, ready};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::Partial;
use value::{ObjectId, PrivateId, PropertyKey, StringId, SymbolId, Value};

/// Instance brands are neither inherited nor enumerable. Ordinary integrity
/// controls do not change the mutability or installation of private fields.
#[test]
fn identity_and_integrity() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Local;
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 9, 2)).unwrap();
        let base = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let child = heap
            .create_object(&host, &mut budget, ObjectKind::Ordinary, Some(base))
            .unwrap();
        let spelling = heap.intern(&host, &mut budget, &[35, 120]).unwrap();
        let symbol = heap
            .create_symbol(&host, &mut budget, Some(spelling))
            .unwrap();
        let name = PrivateId::new(symbol.index()).unwrap();
        for key in [PropertyKey::String(spelling), PropertyKey::Symbol(symbol)] {
            assert!(
                heap.define(&host, &mut budget, base, key, Partial::value(Value::Null))
                    .unwrap()
            );
        }

        heap.set_integrity(&host, &mut budget, base, Integrity::Frozen)
            .unwrap();
        let slot = heap.slot_count().unwrap();
        let first = PrivateElement::Field(Value::Boolean(true));
        assert!(
            heap.add_private(&host, &mut budget, base, name, first)
                .unwrap()
        );
        assert!(
            !heap
                .add_private(
                    &host,
                    &mut budget,
                    base,
                    name,
                    PrivateElement::Field(Value::Undefined)
                )
                .unwrap()
        );
        assert_eq!(
            heap.private(&host, &mut budget, base, name).unwrap(),
            Some(first)
        );
        assert_eq!(heap.private(&host, &mut budget, child, name).unwrap(), None);
        assert_eq!(
            heap.set_private(&host, &mut budget, child, name, Value::Null)
                .unwrap(),
            PrivateSet::Reject
        );
        assert!(
            heap.add_private(&host, &mut budget, child, name, first)
                .unwrap()
        );
        assert_eq!(
            heap.set_private(&host, &mut budget, base, name, Value::Object(child))
                .unwrap(),
            PrivateSet::Written
        );
        assert_eq!(
            heap.private(&host, &mut budget, child, name).unwrap(),
            Some(first)
        );
        assert!(
            heap.test_integrity(&host, &mut budget, base, Integrity::Frozen)
                .unwrap()
        );
        assert_eq!(heap.own_key_count(&host, &mut budget, base).unwrap(), 2);
        assert_eq!(heap.own_key_count(&host, &mut budget, child).unwrap(), 0);
        for value in [
            Value::String(StringId::new(slot)),
            Value::Symbol(SymbolId::new(slot)),
            Value::Object(ObjectId::new(slot)),
        ] {
            assert!(matches!(heap.check_value(value), Err(Fault::InvalidState)));
        }
    }
}

/// A private method rejects writes. An accessor schedules only its setter.
/// Malformed handles fail before installation or a later write.
#[test]
fn methods_and_accessors() {
    let host = Local;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 7, 0)).unwrap();
    let id = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let kind = ObjectKind::Function {
        program: 1,
        function: 2,
        environment: 3,
        home: None,
    };
    let get = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let set = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let name = PrivateId::new(1).unwrap();
    for element in [
        PrivateElement::Method(id),
        PrivateElement::Accessor {
            get: None,
            set: None,
        },
        PrivateElement::Accessor {
            get: Some(get),
            set: Some(id),
        },
        PrivateElement::Field(Value::Object(ObjectId::new(3))),
    ] {
        assert!(matches!(
            heap.add_private(&host, &mut budget, id, name, element),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), 3);
    }
    for (key, element, result) in [
        (1, PrivateElement::Method(get), PrivateSet::Reject),
        (
            2,
            PrivateElement::Accessor {
                get: Some(get),
                set: None,
            },
            PrivateSet::Reject,
        ),
        (
            3,
            PrivateElement::Accessor {
                get: None,
                set: Some(set),
            },
            PrivateSet::Setter(set),
        ),
        (
            4,
            PrivateElement::Accessor {
                get: Some(get),
                set: Some(set),
            },
            PrivateSet::Setter(set),
        ),
    ] {
        let key = PrivateId::new(key).unwrap();
        assert!(
            heap.add_private(&host, &mut budget, id, key, element)
                .unwrap()
        );
        assert_eq!(
            heap.set_private(&host, &mut budget, id, key, Value::Number(1.0))
                .unwrap(),
            result
        );
        assert_eq!(
            heap.private(&host, &mut budget, id, key).unwrap(),
            Some(element)
        );
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(4));
    assert!(matches!(
        heap.private(&host, &mut Budget::new(&policy), id, name),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    policy.set(Resource::Fuel, Limit::Finite(5));
    assert_eq!(
        heap.private(&host, &mut Budget::new(&policy), id, name)
            .unwrap(),
        Some(PrivateElement::Method(get))
    );
}
