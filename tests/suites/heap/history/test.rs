//! Model ordinary property histories independently of their heap representation.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, OwnedBudget, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_snapshot::{Decoder, Encoder};
use jillclimb_snapshot_examples::{Encoding, Output};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct History {
    owner: ObjectId,
    entries: Vec<(PropertyKey, Value)>,
}

impl History {
    fn check(&self, heap: &mut Heap<Local>, budget: &mut Budget, keys: &[PropertyKey]) {
        for &key in keys {
            let expected = self.entries.iter().find(|(name, _)| *name == key);
            let got = heap.own(&Local, budget, self.owner, key).unwrap();
            if let Some((_, value)) = expected {
                assert!(
                    matches!(got.unwrap().kind, Kind::Data { value: actual, .. } if actual == *value)
                );
            } else {
                assert!(got.is_none());
            }
        }
        let count = heap.own_key_count(&Local, budget, self.owner).unwrap();
        assert_eq!(count, self.entries.len());
        let mut cursor = heap.own_keys(&Local, budget, self.owner).unwrap();
        for strings in [true, false] {
            for &(key, _) in &self.entries {
                if matches!(key, PropertyKey::String(_)) == strings {
                    assert_eq!(cursor.next(&Local, budget, heap).unwrap(), Some(key));
                }
            }
        }
        assert_eq!(cursor.next(&Local, budget, heap).unwrap(), None);
    }
}

fn round_trip(
    heap: &Heap<Local>,
    budget: &Budget,
    policy: &Policy,
    encoding: Encoding,
) -> (OwnedHeap<Local>, OwnedBudget) {
    let mut output = Output::new(encoding);
    let mut encoder = Encoder::new(&Local, &mut output, budget, 1).unwrap();
    heap.write_snapshot(&mut encoder).unwrap();
    let checkpoint = encoder.finish().unwrap();
    let mut input = output.input();
    let (mut decoder, mut resumed) =
        Decoder::new(&Local, &mut input, &checkpoint, policy, 1).unwrap();
    let restored = ready(Heap::read_snapshot(&Local, &mut resumed, &mut decoder)).unwrap();
    decoder.finish().unwrap();
    (restored, resumed)
}

fn exercise(policy: &Policy, encoding: Encoding) {
    let mut heap = Heap::new();
    let mut budget = Budget::new(policy);
    ready(heap.reserve(&Local, &mut budget, 3000, 512)).unwrap();
    let mut histories = Vec::new();
    for _ in 0..3 {
        let owner = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        histories.push(History {
            owner,
            entries: Vec::new(),
        });
    }
    let mut keys = Vec::new();
    for n in 0..64 {
        let name = heap
            .intern(&Local, &mut budget, &[107, 0x4000 + n])
            .unwrap();
        let symbol = heap.create_symbol(&Local, &mut budget, Some(name)).unwrap();
        keys.extend([PropertyKey::String(name), PropertyKey::Symbol(symbol)]);
    }
    let mut seed = 0x5d06_9ffe_3882_e17bu64;
    for step in 1..=1200u32 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        let table = &mut histories[(seed % 3) as usize];
        let key = keys[((seed >> 32) & 127) as usize];
        if seed & 0x300 == 0 {
            assert!(heap.delete(&Local, &mut budget, table.owner, key).unwrap());
            table.entries.retain(|(k, _)| *k != key);
        } else {
            let value = Value::Number(f64::from(step));
            assert!(
                heap.define(
                    &Local,
                    &mut budget,
                    table.owner,
                    key,
                    Descriptor::data(value).into()
                )
                .unwrap()
            );
            if let Some((_, v)) = table.entries.iter_mut().find(|(k, _)| *k == key) {
                *v = value;
            } else {
                table.entries.push((key, value));
            }
        }
        if step.is_multiple_of(300) {
            for history in &histories {
                history.check(&mut heap, &mut budget, &keys);
            }
            (heap, budget) = round_trip(&heap, &budget, policy, encoding);
            for history in &histories {
                history.check(&mut heap, &mut budget, &keys);
            }
            if step < 1200 {
                for _ in 0..(253 + step / 300) {
                    heap.create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
                        .unwrap();
                }
            }
        }
    }
}

/// Each live key retains its value and insertion order across interleaved
/// updates, deletion, recreation, distant predecessors and repeated restores.
#[test]
fn seeded_property_history() {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            exercise(&policy, encoding);
        }
    }
}

/// Arbitrary append, rollback and branch order preserves every published
/// UTF-16 spelling and canonical identity after repeated restores.
#[test]
fn mixed_string_history() {
    for policy in [Policy::default(), Policy::permissive()] {
        for encoding in [Encoding::Fixed, Encoding::Varint] {
            let mut heap = Heap::new();
            let mut budget = Budget::new(&policy);
            ready(heap.reserve(&Local, &mut budget, 1, 2)).unwrap();
            let start = vec![0x61, 0xd800];
            let first = heap.intern(&Local, &mut budget, &start).unwrap();
            let mut values = vec![(start, first)];
            let mut seed = 0x6fb1_722du32;
            let mut shared = 0;
            for i in 0u32..512 {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let parent = if i.is_multiple_of(7) {
                    (seed as usize) % values.len()
                } else {
                    values.len() - 1
                };
                let (mut text, id) = values[parent].clone();
                let start = text.len();
                if !i.is_multiple_of(5) {
                    text.push([0xdc00, 65, 0, 0xd802][(seed & 3) as usize]);
                }
                ready(heap.reserve(&Local, &mut budget, 3, text.len())).unwrap();
                if i.is_multiple_of(2) {
                    heap.create_symbol(&Local, &mut budget, Some(id)).unwrap();
                }
                let prefix = heap.strings().unwrap().can_extend(id).then_some(id);
                let units = if prefix.is_some() {
                    shared += 1;
                    &text[start..]
                } else {
                    text.as_slice()
                };
                let slots = heap.slot_count().unwrap();
                let mut batch = heap.batch();
                let actual = batch
                    .write_string(&Local, &mut budget, prefix, units.len(), |_, to, _| {
                        to.copy_from_slice(units);
                        Ok(units.len())
                    })
                    .unwrap();
                assert_eq!(batch.string(actual).unwrap(), text);
                if let Some((_, expected)) = values.iter().find(|(t, _)| *t == text) {
                    assert_eq!(actual, *expected);
                    assert_eq!(batch.slot_count().unwrap(), slots);
                }
                if i.is_multiple_of(11) {
                    drop(batch);
                    assert_eq!(heap.slot_count().unwrap(), slots);
                } else {
                    batch.commit();
                    values.push((text, actual));
                }
                if (i + 1).is_multiple_of(128) {
                    (heap, budget) = round_trip(&heap, &budget, &policy, encoding);
                    for (units, id) in &values {
                        assert_eq!(heap.string(*id).unwrap(), units);
                        assert_eq!(heap.find(&Local, &mut budget, units).unwrap(), Some(*id));
                    }
                }
            }
            assert!(shared > 256);
        }
    }
}
