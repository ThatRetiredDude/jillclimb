#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_binary::ElementType;
use jillclimb_buffers::Buffers;
use jillclimb_heap::{Heap, Integrity, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_property::{Descriptor, Partial};
use jillclimb_typed_array::Buffer;
use jillclimb_value::{PropertyKey, Value};

/// Integer-indexed names must consult the backing store, even when invalid,
/// absent, not interned, or inherited through an ordinary receiver.
#[test]
fn numeric_names_require_buffer() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 40, 96)).unwrap();
    let shape = Buffer::new(1, None).unwrap();
    let mut buffers = Buffers::new();
    let prepared = ready(buffers.prepare(&Local, &mut budget, shape)).unwrap();
    let buffer = ready(heap.publish_buffer(prepared.ready(), None, None)).unwrap();

    let target = ready(heap.create_buffer_alias(
        &Local,
        &mut budget,
        &buffers,
        buffer,
        jillclimb_heap::BufferAlias::Elements {
            element: ElementType::Uint8,
            byte_offset: 0,
            length: None,
        },
        None,
    ))
    .unwrap()
    .unwrap();
    let child = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(target))
        .unwrap();
    let data = Descriptor::data(Value::Null).into();
    for name in [
        "0",
        "-0",
        "NaN",
        "Infinity",
        "1.5",
        "4294967295",
        "9007199254740992",
    ] {
        let text: Vec<_> = name.encode_utf16().collect();
        assert!(
            heap.own_units(&Local, &mut budget, child, &text)
                .unwrap()
                .is_none()
        );
        assert!(matches!(
            heap.own_units(&Local, &mut budget, target, &text),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            heap.lookup_units(&Local, &mut budget, child, &text),
            Err(Fault::Unsupported)
        ));
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, name).unwrap());
        assert!(matches!(
            heap.define(&Local, &mut budget, target, key, data),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            heap.delete(&Local, &mut budget, target, key),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            heap.lookup(&Local, &mut budget, child, key),
            Err(Fault::Unsupported)
        ));
    }
    // An ordinary own property cannot become an integer-indexed element
    // by copying a view, nor may a live view shed its buffer checks.
    let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, "0").unwrap());
    assert!(heap.define(&Local, &mut budget, child, key, data).unwrap());
    let view_kind = heap.kind(target).unwrap();
    assert_eq!(
        heap.replace_kind(&Local, &mut budget, child, view_kind),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        heap.replace_kind(&Local, &mut budget, target, ObjectKind::Ordinary),
        Err(Fault::InvalidState)
    );
    assert!(heap.own(&Local, &mut budget, child, key).unwrap().is_some());
    assert!(heap.delete(&Local, &mut budget, child, key).unwrap());
    for name in ["01", "-00", "+0", "length"] {
        let mut batch = heap.batch();
        let key = PropertyKey::String(batch.intern_str(&Local, &mut budget, name).unwrap());
        assert!(
            batch
                .commit_define(&Local, &mut budget, target, key, data)
                .unwrap()
        );
        assert!(
            heap.lookup(&Local, &mut budget, child, key)
                .unwrap()
                .is_some()
        );
        assert!(heap.delete(&Local, &mut budget, target, key).unwrap());
    }
    assert!(matches!(
        heap.own_keys(&Local, &mut budget, target),
        Err(Fault::Unsupported)
    ));
    assert!(matches!(
        heap.own_key_count(&Local, &mut budget, target),
        Err(Fault::Unsupported)
    ));
    assert!(matches!(
        heap.prevent_extensions(&Local, &mut budget, target),
        Err(Fault::Unsupported)
    ));
    for mode in [Integrity::Sealed, Integrity::Frozen] {
        assert!(matches!(
            heap.set_integrity(&Local, &mut budget, target, mode),
            Err(Fault::Unsupported)
        ));
        assert!(matches!(
            heap.test_integrity(&Local, &mut budget, target, mode),
            Err(Fault::Unsupported)
        ));
    }
    assert!(heap.extensible(target).unwrap());
}

/// Batch definitions may extend sparse arrays. Shrinking their length
/// requires a separate path because failed shrinkage can delete elements.
#[test]
fn array_batch_and_virtual_own() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 8, 24)).unwrap();
    let kind = ObjectKind::Array {
        length: 0,
        writable: true,
    };
    let target = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let mut batch = heap.batch();
    let key = PropertyKey::String(batch.intern_str(&Local, &mut budget, "1000").unwrap());
    assert!(
        batch
            .commit_define(
                &Local,
                &mut budget,
                target,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
    );
    let units: Vec<_> = "length".encode_utf16().collect();
    assert!(
        heap.own_units(&Local, &mut budget, target, &units)
            .unwrap()
            .is_some()
    );
    assert!(heap.find(&Local, &mut budget, &units).unwrap().is_none());
    let mut batch = heap.batch();
    let length = PropertyKey::String(batch.intern(&Local, &mut budget, &units).unwrap());
    assert!(matches!(
        batch.commit_define(
            &Local,
            &mut budget,
            target,
            length,
            Partial::value(Value::Number(0.0))
        ),
        Err(Fault::Unsupported)
    ));
    assert!(heap.find(&Local, &mut budget, &units).unwrap().is_none());
    assert!(matches!(
        heap.kind(target).unwrap(),
        ObjectKind::Array { length: 1001, .. }
    ));
    assert!(
        heap.own(&Local, &mut budget, target, key)
            .unwrap()
            .is_some()
    );
}
