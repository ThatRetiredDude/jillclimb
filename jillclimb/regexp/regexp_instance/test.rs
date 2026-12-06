#![cfg(test)]
#![forbid(unsafe_code)]

use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use policy::{Budget, Policy};
use property::{Descriptor, Kind, Partial};
use regexp_instance::reset;
use value::{PropertyKey, Value};

/// Ordinary strict assignment creates an own data property without
/// changing a writable inherited lastIndex.
#[test]
fn create_and_shadow() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    assert!(ready(reset(&Local, &mut budget, &mut heap, parent)).unwrap());
    let key = PropertyKey::String(
        heap.find(&Local, &mut budget, &b"lastIndex".map(u16::from))
            .unwrap()
            .unwrap(),
    );
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            key,
            Partial::value(Value::Number(-0.0))
        )
        .unwrap()
    );
    assert!(ready(reset(&Local, &mut budget, &mut heap, child)).unwrap());
    for (id, expected) in [(parent, -0.0), (child, 0.0)] {
        let descriptor = heap.own(&Local, &mut budget, id, key).unwrap().unwrap();
        let Kind::Data {
            value,
            writable: true,
        } = descriptor.kind
        else {
            panic!()
        };
        assert!(descriptor.configurable && descriptor.enumerable);
        assert!(value.same_value(Value::Number(expected)));
    }
}

/// Strict assignment cannot create on a sealed receiver or write through
/// either a getter-only property or a non-writable matching value.
#[test]
fn rejected_writes() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 5, 9)).unwrap();
    let sealed = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.prevent_extensions(&Local, &mut budget, sealed)
        .unwrap();
    assert!(!ready(reset(&Local, &mut budget, &mut heap, sealed)).unwrap());
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "lastIndex").unwrap());
    for kind in [
        Kind::Data {
            value: Value::Number(0.0),
            writable: false,
        },
        Kind::Accessor {
            get: None,
            set: None,
        },
    ] {
        let descriptor = Descriptor {
            configurable: true,
            enumerable: true,
            kind,
        };
        assert!(
            heap.define(&Local, &mut budget, parent, key, descriptor.into())
                .unwrap()
        );
        assert!(!ready(reset(&Local, &mut budget, &mut heap, child)).unwrap());
        assert!(heap.own(&Local, &mut budget, child, key).unwrap().is_none());
    }
}
