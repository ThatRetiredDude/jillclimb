//! Model ordinary property histories independently of their heap representation.
#![forbid(unsafe_code)]
#![cfg(test)]

use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use policy::{Budget, Policy};
use property::{Descriptor, Kind};
use snapshot::{Decoder, Encoder};
use snapshot_examples::{Encoding, Output};
use value::{ObjectId, PropertyKey, Value};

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
) -> (Heap<Local>, Budget) {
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
