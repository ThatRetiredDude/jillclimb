#![forbid(unsafe_code)]
#![cfg(test)]

use heap::{ClassField, Heap, ObjectKind};
use heap_test_host::{Local, ready};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::Partial;
use value::{PropertyKey, Value};

/// Insertion-order identities survive all ten radix branches and collisions
/// with non-string records interspersed. Repeated lookups cost finite fuel.
#[test]
fn interleaved() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Local;
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let mut ids = Vec::new();
        let mut seed = 0x04bdu16;
        for _ in 0..4096 {
            seed = seed.wrapping_mul(109).wrapping_add(17);
            let text = [0xd800, seed, 0xdc00];
            ready(heap.reserve(&host, &mut budget, 2, text.len())).unwrap();
            assert_eq!(heap.find(&host, &mut budget, &text).unwrap(), None);
            let id = heap.intern(&host, &mut budget, &text).unwrap();
            heap.create_symbol(&host, &mut budget, Some(id)).unwrap();
            ids.push((text, id));
        }
        ready(heap.reserve(&host, &mut budget, 1, 3)).unwrap();
        let slots = heap.slot_count().unwrap();
        for (text, id) in ids {
            assert_eq!(heap.intern(&host, &mut budget, &text).unwrap(), id);
            assert_eq!(heap.string(id).unwrap(), text);
        }
        assert_eq!(heap.slot_count().unwrap(), slots);
    }
}

/// Equal hashes and lengths cannot hide a difference in a later chunk.
/// A failed metered lookup leaves the old root intact.
#[test]
fn hash_collision() {
    let host = Local;
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    let mut heap = Heap::new();
    let mut first = vec![0xd800; 300];
    let mut second = first.clone();
    first.extend([15457, 54522, 12614]);
    second.extend([37575, 49770, 10080]);
    // Both hashes are 0x178bab1c.
    ready(heap.reserve(&host, &mut budget, 2, 606)).unwrap();
    let a = heap.intern(&host, &mut budget, &first).unwrap();
    let b = heap.intern(&host, &mut budget, &second).unwrap();
    assert_ne!(a, b);
    policy.set(Resource::Fuel, Limit::Finite(304));
    assert!(matches!(
        heap.find(&host, &mut Budget::new(&policy), &first),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(heap.find(&host, &mut budget, &first).unwrap(), Some(a));
    assert_eq!(heap.find(&host, &mut budget, &second).unwrap(), Some(b));
}

/// Discarding a field initializer also discards its new name. Reusing
/// those slots preserves an outer property-key frame and its old name.
#[test]
fn staged_root() {
    let host = Local;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 8, 6)).unwrap();
    let closure = |function| ObjectKind::Function {
        program: 0,
        function,
        environment: 0,
        home: None,
    };
    let class = heap
        .create_object(&host, &mut budget, closure(0), None)
        .unwrap();
    let name = heap.intern(&host, &mut budget, &[97, 98]).unwrap();
    let key = PropertyKey::String(name);
    assert!(
        heap.define(&host, &mut budget, class, key, Partial::value(Value::Null))
            .unwrap()
    );
    let mut frame = ready(heap::snapshot_keys(
        &host,
        &mut budget,
        &mut heap,
        class,
        &[],
    ))
    .unwrap();
    for (label, valid) in [(99, false), (100, true)] {
        let mut batch = heap.batch();
        let key = batch.intern(&host, &mut budget, &[label, 98]).unwrap();
        let initializer = batch
            .create_object(&host, &mut budget, closure(1), None)
            .unwrap();
        let field = ClassField {
            class,
            key: PropertyKey::String(key),
            initializer,
        };
        assert_eq!(
            batch
                .commit_field(&host, &mut budget, field, |_| valid)
                .is_ok(),
            valid
        );
        assert_eq!(
            heap.find(&host, &mut budget, &[label, 98]).unwrap(),
            valid.then_some(key)
        );
    }
    assert_eq!(heap.find(&host, &mut budget, &[99, 98]).unwrap(), None);
    assert_eq!(
        heap.find(&host, &mut budget, &[97, 98]).unwrap(),
        Some(name)
    );
    assert_eq!(frame.next(&host, &mut budget, &heap).unwrap(), Some(key));
    frame.release(&mut budget, &mut heap).unwrap();
}
