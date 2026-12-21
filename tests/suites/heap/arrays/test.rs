#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Data {
    heap: OwnedHeap<Local>,
    id: ObjectId,
    length: PropertyKey,
    keys: [PropertyKey; 7],
    budget: OwnedBudget,
}

impl Data {
    fn new(policy: &Policy) -> Self {
        let mut heap = Heap::new();
        let mut budget = Budget::new(policy);
        ready(heap.reserve(&Local, &mut budget, 16, 30)).unwrap();
        let id = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Array {
                    length: 0,
                    writable: true,
                },
                None,
            )
            .unwrap();
        let length = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
        let keys = [1, 8, 2, 7, 4, u32::MAX - 1, u32::MAX].map(|n| {
            let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, n).unwrap());
            let desc = Descriptor {
                configurable: n != 2 && n != 4,
                ..Descriptor::data(Value::Null)
            };
            assert!(
                heap.define(&Local, &mut budget, id, key, desc.into())
                    .unwrap()
            );
            key
        });
        Self {
            heap,
            id,
            length,
            keys,
            budget,
        }
    }

    fn truncate(&mut self) -> Result<bool, Fault<std::collections::TryReserveError>> {
        let change = Partial {
            change: Change::Data {
                value: Value::Number(0.0),
                writable: Some(false),
            },
            ..Partial::default()
        };
        self.heap
            .define(&Local, &mut self.budget, self.id, self.length, change)
    }

    fn live(&self) -> [bool; 7] {
        let mut probe = Budget::new(&Policy::default());
        self.keys.map(|key| {
            self.heap
                .own(&Local, &mut probe, self.id, key)
                .unwrap()
                .is_some()
        })
    }
}

fn read_data(descriptor: Descriptor) -> Value {
    let Kind::Data {
        value,
        writable: true,
    } = descriptor.kind
    else {
        panic!("expected writable data");
    };
    assert!(descriptor.configurable && descriptor.enumerable);
    value
}

/// A rejected shrink still removes every higher configurable index. The
/// highest undeletable index controls the final, now non-writable length.
#[test]
fn blocked_shrink() {
    let mut data = Data::new(&Policy::default());
    assert_eq!(data.truncate(), Ok(false));
    assert_eq!(
        data.heap.kind(data.id),
        Ok(ObjectKind::Array {
            length: 5,
            writable: false
        })
    );
    assert_eq!(data.live(), [true, false, true, false, true, false, true]);
    assert!(
        !data
            .heap
            .define(
                &Local,
                &mut data.budget,
                data.id,
                data.length,
                Partial::value(Value::Number(6.0))
            )
            .unwrap()
    );
}

/// Popping a reused index needs no walk over the history of earlier
/// deletions. A live, non-configurable index still blocks the same shrink.
#[test]
fn shrink_over_deleted_index() {
    let mut data = Data::new(&Policy::default());
    let heap = &mut data.heap;
    let budget = &mut data.budget;
    let id = data.id;
    let index = data.keys[5];
    let last = u32::MAX - 1;
    ready(heap.reserve(&Local, budget, 33, 0)).unwrap();
    assert_eq!(heap.delete(&Local, budget, id, index), Ok(true));
    let mut cost = None;
    for _ in 0..32 {
        // Put the newest matching record at the head each time.
        let value = Descriptor::data(Value::Null);
        assert_eq!(
            heap.define(&Local, budget, id, index, value.into()),
            Ok(true)
        );
        assert_eq!(heap.delete(&Local, budget, id, index), Ok(true));
        let start = budget.used(Resource::Fuel);
        assert_eq!(heap.set_array_length(&Local, budget, id, last), Ok(true));
        let spent = budget.used(Resource::Fuel) - start;
        assert_eq!(spent, *cost.get_or_insert(spent));
    }
    let blocker = Descriptor {
        configurable: false,
        ..Descriptor::data(Value::Null)
    };
    assert_eq!(
        heap.define(&Local, budget, id, index, blocker.into()),
        Ok(true)
    );
    assert_eq!(heap.set_array_length(&Local, budget, id, last), Ok(false));
    assert_eq!(data.live(), [true; 7]);
}

/// Exhaustion before publication must preserve even deletable indices,
/// including on the path where a guest length change would be rejected.
#[test]
fn no_partial_shrink_after_exhaustion() {
    let mut policy = Policy::permissive();
    let mut data = Data::new(&policy);
    let start = data.budget.used(Resource::Fuel);
    assert!(!data.truncate().unwrap());
    for allowance in start..data.budget.used(Resource::Fuel) {
        policy.set(Resource::Fuel, Limit::Finite(allowance));
        let mut trial = Data::new(&policy);
        assert_eq!(trial.truncate(), Err(Fault::Exhausted(Resource::Fuel)));
        assert_eq!(trial.live(), [true; 7]);
        assert_eq!(
            trial.heap.kind(trial.id),
            Ok(ObjectKind::Array {
                length: u32::MAX,
                writable: true
            })
        );
    }
}

/// Growing creates holes and never resurrects deleted indices. Array
/// lengths normalize negative zero even on a non-writable property.
#[test]
fn holes_and_negative_zero() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 3, 6)).unwrap();
    let id = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: true,
            },
            None,
        )
        .unwrap();
    let length = PropertyKey::String(heap.intern_str(&Local, &mut budget, "length").unwrap());
    let one = PropertyKey::String(heap.intern_index(&Local, &mut budget, 1).unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            id,
            one,
            Descriptor::data(Value::Null).into()
        )
        .unwrap()
    );
    heap.prevent_extensions(&Local, &mut budget, id).unwrap();
    for next in [-0.0, 64.0, 0.0] {
        assert!(
            heap.define(
                &Local,
                &mut budget,
                id,
                length,
                Partial::value(Value::Number(next))
            )
            .unwrap()
        );
        assert!(heap.own(&Local, &mut budget, id, one).unwrap().is_none());
    }
    let flags = Partial {
        change: Change::Writable(false),
        ..Partial::default()
    };
    assert!(heap.define(&Local, &mut budget, id, length, flags).unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            id,
            length,
            Partial::value(Value::Number(-0.0))
        )
        .unwrap()
    );
    let Kind::Data {
        value: Value::Number(n),
        writable: false,
    } = heap
        .own(&Local, &mut budget, id, length)
        .unwrap()
        .unwrap()
        .kind
    else {
        panic!("invalid length")
    };
    assert_eq!(n.to_bits(), 0);
}

/// Refilling more indices than the property hash has buckets still reuses
/// every exact key. A colliding index must never inherit its neighbor's value.
#[test]
fn refill_retains_one_record_per_index() {
    const SIZE: u32 = 5_000;
    const CYCLES: u32 = 64;
    for p in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&p);
        ready(heap.reserve(&Local, &mut budget, 10_001, 20_000)).unwrap();
        let object = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Array {
                    length: 0,
                    writable: true,
                },
                None,
            )
            .unwrap();
        let keys: Vec<_> = (0..SIZE)
            .map(|n| PropertyKey::String(heap.intern_index(&Local, &mut budget, n).unwrap()))
            .collect();
        let original = heap.slot_count().unwrap();
        let [fresh, refill, repeated] = [0, 1, 2].map(|round| {
            assert!(
                heap.set_array_length(&Local, &mut budget, object, 0)
                    .unwrap()
            );
            let start = budget.used(Resource::Fuel);
            for (&key, i) in keys.iter().zip(0..SIZE) {
                let descriptor = Descriptor::data(Value::Number(f64::from(round * SIZE + i)));
                assert!(
                    heap.define(&Local, &mut budget, object, key, descriptor.into())
                        .unwrap()
                );
            }
            let cost = budget.used(Resource::Fuel) - start;
            assert_eq!(heap.slot_count().unwrap(), original + SIZE);
            for (&key, i) in keys.iter().zip(0..SIZE) {
                let value = Value::Number(f64::from(round * SIZE + i));
                assert_eq!(
                    read_data(heap.own(&Local, &mut budget, object, key).unwrap().unwrap()),
                    value
                );
            }
            cost
        });
        assert!(
            refill < 2 * fresh && repeated < 2 * fresh,
            "first fill cost {fresh}, refills cost {refill} and {repeated}"
        );

        // Cycling one index on either side of a long gap costs less than
        // writing the whole array once. Include both deletion and regrowth.
        assert!(
            heap.set_array_length(&Local, &mut budget, object, 0)
                .unwrap()
        );
        for i in [0, SIZE - 1] {
            let key = keys[i as usize];
            let data = Descriptor::data(Value::Null).into();
            let start = budget.used(Resource::Fuel);
            for _ in 0..CYCLES {
                assert!(heap.define(&Local, &mut budget, object, key, data).unwrap());
                assert!(heap.delete(&Local, &mut budget, object, key).unwrap());
                assert!(
                    heap.set_array_length(&Local, &mut budget, object, i)
                        .unwrap()
                );
            }
            let spent = budget.used(Resource::Fuel) - start;
            assert!(
                spent < fresh,
                "cycling index {i} cost {spent}, full write cost {fresh}"
            );
            assert_eq!(heap.slot_count().unwrap(), original + SIZE);
        }
    }
}

/// Both pairs can refill in insertion order across a deleted name,
/// even when the heap has no room for another property row.
#[test]
fn alternating_refills_at_capacity() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 11, 5)).unwrap();
    let array = ObjectKind::Array {
        length: 0,
        writable: true,
    };
    let id = heap
        .create_object(&Local, &mut budget, array, None)
        .unwrap();
    let data = Descriptor::data(Value::Null).into();
    let [zero, name, two, one, three] = ["0", "x", "2", "1", "3"].map(|s| {
        let key = PropertyKey::String(heap.intern_str(&Local, &mut budget, s).unwrap());
        assert_eq!(heap.define(&Local, &mut budget, id, key, data), Ok(true));
        key
    });
    assert_eq!(heap.delete(&Local, &mut budget, id, name), Ok(true));
    ready(heap.collect(&Local, &mut budget)).unwrap();
    let even = [zero, two];
    let odd = [one, three];
    for pair in [even, odd, even, odd] {
        assert_eq!(heap.set_array_length(&Local, &mut budget, id, 0), Ok(true));
        for key in pair {
            assert_eq!(heap.define(&Local, &mut budget, id, key, data), Ok(true));
        }
        assert_eq!(heap.own_key_count(&Local, &mut budget, id), Ok(3));
    }
}

/// A deleted last array index is still absent after every rejected write.
/// Its descriptor and the extension to the maximum length commit together.
#[test]
fn refill_obeys_the_batch_floor_and_fuel_limit() {
    for live_tail in [false, true] {
        let setup = |policy: &Policy| {
            let mut data = Data::new(policy);
            if !live_tail {
                assert!(
                    data.heap
                        .delete(&Local, &mut data.budget, data.id, data.keys[6])
                        .unwrap()
                );
            }
            data
        };
        let mut data = setup(&Policy::default());
        assert!(
            data.heap
                .set_array_length(&Local, &mut data.budget, data.id, 5)
                .unwrap()
        );
        let key = data.keys[5];
        let descriptor = Descriptor::data(Value::Object(data.id));
        let slots = data.heap.slot_count().unwrap();
        assert_eq!(
            data.heap
                .batch()
                .define(&Local, &mut data.budget, data.id, key, descriptor.into()),
            Err(Fault::InvalidState)
        );
        let start = data.budget.used(Resource::Fuel);
        assert!(
            data.heap
                .define(&Local, &mut data.budget, data.id, key, descriptor.into())
                .unwrap()
        );
        let fuel = data.budget.used(Resource::Fuel) - start;
        for limit in 0..=fuel {
            // Replay the prefix on its own payer, leaving exactly the tested credit.
            let mut p = Policy::permissive();
            p.set(Resource::Fuel, Limit::Finite(start + limit));
            let mut data = setup(&p);
            assert!(
                data.heap
                    .set_array_length(&Local, &mut data.budget, data.id, 5)
                    .unwrap()
            );
            assert_eq!(data.budget.used(Resource::Fuel), start);
            let key = data.keys[5];
            let descriptor = Descriptor::data(Value::Object(data.id));
            let result =
                data.heap
                    .define(&Local, &mut data.budget, data.id, key, descriptor.into());
            let mut probe = Budget::new(&Policy::default());
            let present = data.heap.own(&Local, &mut probe, data.id, key).unwrap();
            let length = if limit < fuel {
                assert_eq!(result, Err(Fault::Exhausted(Resource::Fuel)));
                assert!(present.is_none());
                5
            } else {
                assert_eq!(result, Ok(true));
                assert_eq!(read_data(present.unwrap()), Value::Object(data.id));
                u32::MAX
            };
            assert_eq!(
                data.heap.kind(data.id),
                Ok(ObjectKind::Array {
                    length,
                    writable: true
                })
            );
            // A live later string key requires a new insertion event.
            let appended = u32::from(live_tail && limit == fuel);
            assert_eq!(data.heap.slot_count().unwrap(), slots + appended);
            if limit == fuel {
                let mut newest = None;
                data.heap
                    .visit_enumerable(&Local, data.id, usize::MAX, |name, _| {
                        newest = Some(String::from_utf16(name).unwrap());
                        std::ops::ControlFlow::Break(())
                    })
                    .unwrap();
                assert_eq!(newest.as_deref(), Some("4294967294"));
            }
        }
    }
}
