#![forbid(unsafe_code)]
#![cfg(test)]

use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, Intrinsic, ObjectMethod, WellKnownSymbol};
use policy::{Budget, Fault, Policy};
use property::Descriptor;
use to_object::{get_prototype_from_constructor, to_object};
use value::{PropertyKey, StringId, Value};

fn realm() -> (Budget, Heap<Local>) {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 12;
    ready(heap.reserve(&Local, &mut budget, slots, 16)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    for name in [
        Intrinsic::NumberPrototype,
        Intrinsic::SymbolPrototype,
        Intrinsic::StringPrototype,
    ] {
        let prototype = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(name, prototype).unwrap();
    }
    (budget, heap)
}

/// Boxing preserves the primitive slot and original intrinsic prototype.
/// Each conversion creates a fresh wrapper but objects retain identity.
#[test]
fn primitive_wrappers() {
    let (mut budget, mut heap) = realm();
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    let string = heap.intern(&Local, &mut budget, &[0xd800]).unwrap();
    for (input, kind, prototype) in [
        (
            Value::Number(-0.0),
            ObjectKind::Number(-0.0),
            Intrinsic::NumberPrototype,
        ),
        (
            Value::Symbol(symbol),
            ObjectKind::Symbol(symbol),
            Intrinsic::SymbolPrototype,
        ),
        (
            Value::String(string),
            ObjectKind::String(string),
            Intrinsic::StringPrototype,
        ),
    ] {
        let boxed = ready(to_object(&Local, &mut budget, &mut heap, input))
            .unwrap()
            .unwrap();
        assert_eq!(heap.kind(boxed).unwrap(), kind);
        if let ObjectKind::Number(value) = heap.kind(boxed).unwrap() {
            assert!(value.is_sign_negative());
        }
        assert_eq!(
            heap.prototype(boxed).unwrap(),
            Some(heap.intrinsic(prototype).unwrap())
        );
        let again = ready(to_object(&Local, &mut budget, &mut heap, input))
            .unwrap()
            .unwrap();
        assert_ne!(again, boxed);
        assert_eq!(
            ready(to_object(
                &Local,
                &mut budget,
                &mut heap,
                Value::Object(boxed)
            ))
            .unwrap(),
            Some(boxed)
        );
    }
}

/// Nullish values and invalid incoming references cannot produce wrappers.
#[test]
fn rejected_values() {
    let (mut budget, mut heap) = realm();
    for input in [Value::Null, Value::Undefined] {
        assert_eq!(
            ready(to_object(&Local, &mut budget, &mut heap, input)).unwrap(),
            None
        );
    }
    assert!(matches!(
        ready(to_object(
            &Local,
            &mut budget,
            &mut heap,
            Value::String(StringId::new(u32::MAX))
        )),
        Err(Fault::InvalidState)
    ));
}

/// A custom new target supplies an inherited prototype. A non-object
/// prototype falls back to the realm's own intrinsic.
#[test]
fn prototype_resolution() {
    let (mut budget, mut heap) = realm();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let constructor = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Object(ObjectMethod::Constructor)),
            Some(parent),
        )
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "prototype").unwrap());
    let default = Intrinsic::NumberPrototype;
    let fallback = heap.intrinsic(default).unwrap();
    for (value, expected) in [(Value::Object(parent), parent), (Value::Null, fallback)] {
        assert!(
            heap.define(
                &Local,
                &mut budget,
                parent,
                key,
                Descriptor::data(value).into()
            )
            .unwrap()
        );
        assert_eq!(
            get_prototype_from_constructor(&Local, &mut budget, &heap, constructor, default)
                .unwrap(),
            expected
        );
    }
}

/// A pre-reserved wrapper remains unpublished if a larger transaction
/// fails, and the same value can be boxed again after rollback.
#[test]
fn reserved_wrapper() {
    let (mut budget, mut heap) = realm();
    let value = Value::Number(3.5);
    let id = {
        let mut batch = heap.batch();
        let id = to_object::to_object_in(&Local, &mut budget, &mut batch, value)
            .unwrap()
            .unwrap();
        assert_eq!(batch.kind(id).unwrap(), ObjectKind::Number(3.5));
        id
    };
    assert!(matches!(heap.kind(id), Err(Fault::InvalidState)));
    assert_eq!(
        ready(to_object(&Local, &mut budget, &mut heap, value)).unwrap(),
        Some(id)
    );
    assert_eq!(heap.kind(id).unwrap(), ObjectKind::Number(3.5));
}
