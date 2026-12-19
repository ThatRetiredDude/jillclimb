#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_property::{Descriptor, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn take(heap: &mut Heap<Local>, budget: &mut Budget, id: ObjectId) -> Vec<PropertyKey> {
    let count = heap.own_key_count(&Local, budget, id).unwrap();
    let mut keys = heap.own_keys(&Local, budget, id).unwrap();
    let mut result = Vec::new();
    while let Some(key) = keys.next(&Local, budget, heap).unwrap() {
        result.push(key);
    }
    assert_eq!(count, result.len());
    result
}

/// Array indices precede string and symbol names. Deleting and
/// recreating a property changes its chronological position.
#[test]
fn mixed_order() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 30, 100)).unwrap();
    let obj = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let [large, last, zero, padded, one, zed] = ["4294967295", "4294967294", "0", "02", "1", "z"]
        .map(|name| PropertyKey::String(heap.intern_str(&Local, &mut budget, name).unwrap()));
    let [left, right] =
        [0, 1].map(|_| PropertyKey::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap()));
    for key in [left, large, last, zero, right, padded, one, zed] {
        assert!(
            heap.define(
                &Local,
                &mut budget,
                obj,
                key,
                Descriptor::data(Value::Null).into()
            )
            .unwrap()
        );
    }
    assert_eq!(
        take(&mut heap, &mut budget, obj),
        [zero, one, last, large, padded, zed, left, right]
    );
    for key in [large, left] {
        assert!(heap.delete(&Local, &mut budget, obj, key).unwrap());
        assert!(
            heap.define(&Local, &mut budget, obj, key, Partial::value(Value::Null))
                .unwrap()
        );
    }
    assert_eq!(
        take(&mut heap, &mut budget, obj),
        [zero, one, last, padded, zed, large, right, left]
    );
}

/// Array and String virtual length is the earliest non-index string key.
/// Missing virtual key spellings require explicit, retryable capacity.
#[test]
fn virtual_names() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 4, 11)).unwrap();
    let text = heap.intern_str(&Local, &mut budget, "abcdefghijk").unwrap();
    let obj = heap
        .create_object(&Local, &mut budget, ObjectKind::String(text), None)
        .unwrap();
    assert_eq!(heap.own_key_count(&Local, &mut budget, obj), Ok(12));
    let mut cursor = heap.own_keys(&Local, &mut budget, obj).unwrap();
    for i in 0..10 {
        let expected = PropertyKey::String(heap.intern_index(&Local, &mut budget, i).unwrap());
        assert_eq!(
            cursor.next(&Local, &mut budget, &mut heap),
            Ok(Some(expected))
        );
    }
    assert_eq!(
        cursor.next(&Local, &mut budget, &mut heap),
        Err(Fault::Capacity)
    );
    ready(heap.reserve(&Local, &mut budget, 12, 40)).unwrap();
    let ten = PropertyKey::String(heap.intern_index(&Local, &mut budget, 10).unwrap());
    assert_eq!(cursor.next(&Local, &mut budget, &mut heap), Ok(Some(ten)));
    let length = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
    assert_eq!(
        cursor.next(&Local, &mut budget, &mut heap),
        Ok(Some(length))
    );
    assert_eq!(cursor.next(&Local, &mut budget, &mut heap), Ok(None));
    let array = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 11,
                writable: true,
            },
            None,
        )
        .unwrap();
    let name = PropertyKey::String(text);
    for key in [name, ten] {
        assert!(
            heap.define(&Local, &mut budget, array, key, Partial::default())
                .unwrap()
        );
    }
    assert_eq!(take(&mut heap, &mut budget, array), [ten, length, name]);
}

/// A virtual key cannot be interned on a second heap funded by the same meter.
#[test]
fn cursor_owner() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 8, 16)).unwrap();
    let text = heap.intern_str(&Local, &mut budget, "x").unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::String(text), None)
        .unwrap();
    let mut keys = heap.own_keys(&Local, &mut budget, object).unwrap();
    let mut peer = ready(heap.duplicate(&Local, &mut budget)).unwrap();
    let spent = budget.used(jillclimb_policy::Resource::Fuel);
    assert_eq!(
        keys.next(&Local, &mut budget, &mut peer),
        Err(Fault::InvalidState)
    );
    assert_eq!(
        ready(keys.next_funded(&Local, &mut budget, &mut peer)),
        Err(Fault::InvalidState)
    );
    assert_eq!(budget.used(jillclimb_policy::Resource::Fuel), spent);
    let mut other = Budget::new(&Policy::default());
    assert_eq!(
        keys.next(&Local, &mut other, &mut heap),
        Err(Fault::InvalidState)
    );
    let index = heap.intern_index(&Local, &mut budget, 0).unwrap();
    assert_eq!(
        keys.next(&Local, &mut budget, &mut heap),
        Ok(Some(PropertyKey::String(index)))
    );
}
