#![forbid(unsafe_code)]
#![cfg(test)]

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use jillclimb_call::{BuiltinStep::Return, CallStep, CallStep::Complete};
use jillclimb_heap::{Heap, HeapHost, ObjectKind, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ReflectMethod, StringMethod, WellKnownSymbol};
use jillclimb_object_receiver::Receiver;
use jillclimb_policy::{Budget, Fault, Host, Policy};
use jillclimb_property::{Change, Descriptor, Partial};
use jillclimb_value::{PropertyKey, StringId, Value};

struct Probe(AtomicUsize);

impl Host for Probe {
    type Error = <Local as Host>::Error;

    fn cancelled(&self) -> bool {
        self.0
            .fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .is_err()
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
    let host = Probe(AtomicUsize::new(usize::MAX));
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
    let got = ready(receiver.get(&host, &mut budget, &mut heap, &[49])).unwrap();
    let Complete(Return(Value::String(unit))) = got else {
        panic!()
    };
    assert_eq!(heap.string(unit).unwrap(), &[98]);
    assert!(matches!(
        ready(receiver.has(&host, &mut budget, &mut heap, &[50])).unwrap(),
        Complete(Return(Value::Boolean(false)))
    ));
    assert!(matches!(
        ready(receiver.get(&host, &mut budget, &mut heap, &[50])).unwrap(),
        Complete(Return(Value::Undefined))
    ));
    assert_eq!(receiver.value(), subject);
    assert_eq!(heap.slot_count().unwrap(), slots);

    host.0.store(left, Relaxed);
    let result = ready(receiver.get(&host, &mut budget, &mut heap, &[112]));
    match result {
        Err(Fault::Cancelled) => {
            assert_eq!(heap.slot_count().unwrap(), slots);
            assert_eq!(receiver.value(), subject);
            return false;
        }
        Ok(CallStep::Call {
            callee,
            receiver: this,
            args,
            ..
        }) => {
            assert_eq!(callee, get);
            assert_eq!(this, receiver.value());
            assert!(args.as_ref().is_empty());
        }
        other => panic!("{other:?}"),
    }
    host.0.store(usize::MAX, Relaxed);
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
    assert!(matches!(
        ready(receiver.has(&host, &mut budget, &mut heap, &[112])).unwrap(),
        Complete(Return(Value::Boolean(true)))
    ));
    assert!(matches!(
        ready(receiver.get(&host, &mut budget, &mut heap, &[112])).unwrap(),
        Complete(Return(Value::Undefined))
    ));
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
        ready(receiver.get(&Local, &mut budget, &mut heap, &[])),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.slot_count().unwrap(), 0);
}

/// An inherited presence check cannot expose the wrapper. An intercepted
/// read must publish its receiver and name together or discard both.
#[test]
fn intercepted_wrapper() {
    for policy in [Policy::default(), Policy::permissive()] {
        assert!((0..1024).any(|left| intercepted(&policy, left)));
    }
}

fn intercepted(policy: &Policy, left: usize) -> bool {
    let host = Probe(AtomicUsize::new(usize::MAX));
    let mut heap = Heap::new();
    let mut budget = Budget::new(policy);
    let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 12;
    ready(heap.reserve(&host, &mut budget, count, 32)).unwrap();
    heap.initialize_roots(&host, &mut budget).unwrap();
    for method in [ReflectMethod::Has, ReflectMethod::Get] {
        let builtin = Builtin::Reflect(method);
        let id = heap
            .create_object(&host, &mut budget, ObjectKind::Builtin(builtin), None)
            .unwrap();
        heap.install_intrinsic(builtin.original().unwrap(), id)
            .unwrap();
    }
    let get = heap.intrinsic(Intrinsic::ReflectGet).unwrap();
    let target = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let kind = ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target,
            handler: target,
        }),
    };
    let proxy = heap.create_object(&host, &mut budget, kind, None).unwrap();
    let parent = heap
        .create_object(&host, &mut budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    heap.install_intrinsic(Intrinsic::NumberPrototype, parent)
        .unwrap();
    let number = Value::Number(42.0);
    let mut receiver = Receiver::new(number).unwrap();
    let key = heap.intern_str(&host, &mut budget, "test").unwrap();
    let slots = heap.slot_count().unwrap();
    let has = ready(receiver.has(&host, &mut budget, &mut heap, &b"test".map(u16::from))).unwrap();
    let CallStep::Call { callee, args, .. } = has else {
        panic!()
    };
    assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectHas).unwrap());
    assert_eq!(args.as_ref(), [Value::Object(proxy), Value::String(key)]);
    assert_eq!(receiver.value(), number);
    assert_eq!(heap.slot_count().unwrap(), slots);

    let name = [65, 0xd800];
    host.0.store(left, Relaxed);
    let step = ready(receiver.get(&host, &mut budget, &mut heap, &name));
    host.0.store(usize::MAX, Relaxed);
    let step = match step {
        Ok(step) => step,
        Err(Fault::Cancelled) => {
            assert_eq!(receiver.value(), number);
            assert_eq!(heap.slot_count().unwrap(), slots);
            return false;
        }
        Err(other) => panic!("{other:?}"),
    };
    let Value::Object(wrapper) = receiver.value() else {
        panic!()
    };
    assert_eq!(heap.prototype(wrapper).unwrap(), Some(parent));
    let key = heap.find(&host, &mut budget, &name).unwrap().unwrap();
    let again = ready(receiver.get(&host, &mut budget, &mut heap, &name)).unwrap();
    for step in [step, again] {
        let CallStep::Call { callee, args, .. } = step else {
            panic!()
        };
        assert_eq!(callee, get);
        assert_eq!(
            args.as_ref(),
            [
                Value::Object(proxy),
                Value::String(key),
                Value::Object(wrapper)
            ]
        );
    }
    assert_eq!(heap.slot_count().unwrap(), slots + 2);
    true
}
