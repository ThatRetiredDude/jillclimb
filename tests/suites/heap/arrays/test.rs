#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Kind, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Data {
    heap: Heap<Local>,
    id: ObjectId,
    length: PropertyKey,
    keys: [PropertyKey; 7],
    budget: Budget,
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
                value: Some(Value::Number(0.0)),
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
        change: Change::Data {
            writable: Some(false),
            value: None,
        },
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
