#![forbid(unsafe_code)]
#![cfg(test)]

use std::cell::Cell;

use access::Get;
use heap::{Heap, HeapHost, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, Intrinsic, StringMethod, WellKnownSymbol};
use object_receiver::Receiver;
use policy::{Budget, Fault, Host, Policy};
use property::{Change, Descriptor, Partial};
use value::{PropertyKey, StringId, Value};

struct Probe(Cell<usize>);

impl Host for Probe {
    type Error = <Local as Host>::Error;

    fn cancelled(&self) -> bool {
        let left = self.0.get();
        self.0.set(left.saturating_sub(1));
        left == 0
    }
}

impl HeapHost for Probe {
    type HeapSlots = <Local as HeapHost>::HeapSlots;
    type StringUnits = <Local as HeapHost>::StringUnits;

    async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
        Local.heap_slots(count).await
    }

    async fn string_units(&self, count: usize) -> Result<Self::StringUnits, Self::Error> {
        Local.string_units(count).await
    }
}

/// A data read and all cancellation points before an inherited getter
/// leave the wrapper unpublished. The first getter establishes identity.
#[test]
fn wrapper_publication() {
    for policy in [Policy::default(), Policy::permissive()] {
        assert!((0..128).any(|left| publish(&policy, left)));
    }
}

fn publish(policy: &Policy, left: usize) -> bool {
    let host = Probe(Cell::new(usize::MAX));
    let mut heap = Heap::new();
    let mut budget = Budget::new(policy);
    let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 12;
    ready(heap.reserve(&host, &mut budget, count, 32)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    let proto = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::StringPrototype, proto)
        .unwrap();
    let get = heap
        .create_object(
            &host,
            &mut budget,
            ObjectKind::Builtin(Builtin::String(StringMethod::ValueOf)),
            None,
        )
        .unwrap();
    let key = PropertyKey::String(heap.intern_str(&host, &mut budget, "p").unwrap());
    let desc = Partial {
        change: Change::Accessor {
            get: Some(Some(get)),
            set: None,
        },
        ..Partial::default()
    };
    assert!(heap.define(&host, &mut budget, proto, key, desc).unwrap());
    let subject = Value::String(heap.intern_str(&host, &mut budget, "ab").unwrap());
    let mut receiver = Receiver::new(subject).unwrap();
    let slots = heap.slot_count().unwrap();
    let got = ready(receiver.lookup(&host, &mut budget, &mut heap, &[49])).unwrap();
    let Some(Get::Value(Value::String(unit))) = got else {
        panic!()
    };
    assert_eq!(heap.string(unit).unwrap(), &[98]);
    assert_eq!(
        ready(receiver.lookup(&host, &mut budget, &mut heap, &[50])).unwrap(),
        None
    );
    assert_eq!(receiver.value(), subject);
    assert_eq!(heap.slot_count().unwrap(), slots);

    host.0.set(left);
    let result = ready(receiver.lookup(&host, &mut budget, &mut heap, &[112]));
    match result {
        Err(Fault::Cancelled) => {
            assert_eq!(heap.slot_count().unwrap(), slots);
            assert_eq!(receiver.value(), subject);
            return false;
        }
        Ok(Some(Get::Getter(callee))) => {
            assert_eq!(callee, get);
        }
        other => panic!("{other:?}"),
    }
    host.0.set(usize::MAX);
    let Value::Object(wrapper) = receiver.value() else {
        panic!()
    };
    assert_eq!(heap.slot_count().unwrap(), slots + 1);
    assert!(
        heap.define(
            &host,
            &mut budget,
            wrapper,
            key,
            Descriptor::data(Value::Undefined).into()
        )
        .unwrap()
    );
    assert_eq!(
        ready(receiver.lookup(&host, &mut budget, &mut heap, &[112])).unwrap(),
        Some(Get::Value(Value::Undefined))
    );
    assert_eq!(receiver.value(), Value::Object(wrapper));
    true
}

/// Reject nullish and dangling string inputs before materializing a wrapper.
#[test]
fn invalid_input() {
    assert!(Receiver::new(Value::Null).is_none());
    assert!(Receiver::new(Value::Undefined).is_none());
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let mut receiver = Receiver::new(Value::String(StringId::new(0))).unwrap();
    assert!(matches!(
        ready(receiver.lookup(&Local, &mut budget, &mut heap, &[])),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), 0);
}
