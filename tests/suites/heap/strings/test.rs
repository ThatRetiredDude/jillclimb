#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{ClassField, Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Partial;
use jillclimb_value::{PropertyKey, Value};

fn colliding_strings() -> (Vec<u16>, Vec<u16>) {
    // Both hashes are 0x178bab1c.
    let mut first = vec![0xd800; 300];
    let mut second = first.clone();
    first.extend([15457, 54522, 12614]);
    second.extend([37575, 49770, 10080]);
    (first, second)
}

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

/// All 4,096 pairs differing only above bit 9 must remain searchable
/// within the ordinary budget, including pairs with unpaired surrogates.
#[test]
fn high_utf16_bits() {
    let host = Local;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 4096, 8192)).unwrap();
    let mut entries = Vec::new();
    for left in 0..64u16 {
        for right in 0..64u16 {
            let text = [left << 10, right << 10];
            let id = heap.intern(&host, &mut budget, &text).unwrap();
            entries.push((text, id));
        }
    }
    for (text, id) in entries {
        assert_eq!(heap.find(&host, &mut budget, &text), Ok(Some(id)));
        assert_eq!(heap.string(id).unwrap(), text);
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
    let (first, second) = colliding_strings();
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

/// Incremental hashing preserves canonical identity across growth and
/// distinguishes colliding strings even when their prefixes differ.
#[test]
fn prefix_hash_collision() {
    let host = Local;
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let (first, second) = colliding_strings();
    ready(heap.reserve(&host, &mut budget, 2, 603)).unwrap();
    let a = heap.intern(&host, &mut budget, &first).unwrap();
    let prefix = heap.intern(&host, &mut budget, &second[..300]).unwrap();
    ready(heap.reserve(&host, &mut budget, 2, 3)).unwrap();
    let duplicate = heap
        .write_string(&host, &mut budget, Some(prefix), 3, |_, suffix, _| {
            suffix.copy_from_slice(&first[300..]);
            Ok(3)
        })
        .unwrap();
    assert_eq!(duplicate, a);
    let longer = heap
        .write_string(&host, &mut budget, Some(prefix), 1, |_, suffix, _| {
            suffix[0] = second[300];
            Ok(1)
        })
        .unwrap();
    let b = heap
        .write_string(&host, &mut budget, Some(longer), 2, |_, suffix, _| {
            suffix.copy_from_slice(&second[301..]);
            Ok(2)
        })
        .unwrap();
    assert_ne!(b, a);
    assert_eq!(heap.find(&host, &mut budget, &first), Ok(Some(a)));
    assert_eq!(heap.find(&host, &mut budget, &second), Ok(Some(b)));
    assert_eq!(heap.string(prefix).unwrap(), &first[..300]);
    assert!(matches!(
        heap.write_string(&host, &mut budget, Some(prefix), 0, |_, _, _| Ok(0)),
        Err(Fault::InvalidState)
    ));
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
    let mut frame = ready(jillclimb_heap::snapshot_keys(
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

/// Rollback permits reuse of a key slot. Registry searches meter each
/// candidate from the physical key, or from zero for implicit units.
#[test]
fn registered_key_order() {
    let host = Local;
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 6, 4)).unwrap();
        let old = heap.intern(&host, &mut budget, &[30, 31]).unwrap();
        let first = heap.registered_symbol(&host, &mut budget, old).unwrap();
        let unit = heap.intern(&host, &mut budget, &[0xd800]).unwrap();
        let second = heap.registered_symbol(&host, &mut budget, unit).unwrap();
        let discarded = {
            let mut batch = heap.batch();
            let key = batch.intern(&host, &mut budget, &[30, 32]).unwrap();
            batch.registered_symbol(&host, &mut budget, key).unwrap();
            key
        };
        let new = heap.intern(&host, &mut budget, &[30, 33]).unwrap();
        assert_eq!(new, discarded);
        assert_eq!(
            heap.find_registered_symbol(&host, &mut budget, new),
            Ok(None)
        );
        heap.create_symbol(&host, &mut budget, Some(new)).unwrap();
        let third = heap.registered_symbol(&host, &mut budget, new).unwrap();
        // One admission charge plus each visited slot through the match.
        for (key, id, fuel) in [(old, first, 3), (unit, second, 4), (new, third, 4)] {
            policy.set(Resource::Fuel, Limit::Finite(fuel - 1));
            assert!(matches!(
                heap.find_registered_symbol(&host, &mut Budget::new(&policy), key),
                Err(Fault::Exhausted(Resource::Fuel))
            ));
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut exact = Budget::new(&policy);
            assert_eq!(
                heap.find_registered_symbol(&host, &mut exact, key),
                Ok(Some(id))
            );
            assert_eq!(exact.used(Resource::Fuel), fuel);
        }
    }
}
