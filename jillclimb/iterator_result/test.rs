#![cfg(test)]
#![forbid(unsafe_code)]

use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Intrinsic, WellKnownSymbol};
use iterator_result::{SLOTS, UNITS, create};
use policy::{Budget, Fault, Policy};
use property::Kind;
use value::{ObjectId, PropertyKey, StringId, Value};

/// Insufficient storage for the last name rolls back the first property
/// and object. Retrying yields ordinary, independently mutable properties.
#[test]
fn result_transaction() {
    let mut heap = Heap::<Local>::new();
    let mut budget = Budget::new(&Policy::default());
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1 + SLOTS;
    ready(heap.reserve(&Local, &mut budget, slots, UNITS - 1)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let prototype = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::ObjectPrototype, prototype)
        .unwrap();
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
    let mut heap = Heap::<Local>::new();
    let mut budget = Budget::new(&Policy::default());
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 1 + SLOTS;
    ready(heap.reserve(&Local, &mut budget, slots, UNITS)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let prototype = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::ObjectPrototype, prototype)
        .unwrap();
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
