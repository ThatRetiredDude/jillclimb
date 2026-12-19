#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep};
use jillclimb_heap::{ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intl_legacy::{ChainReceiver, Formatter, Request, Step, begin, resume};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn receiver(budget: &mut Budget) -> (OwnedHeap<Local>, ObjectId, ObjectId) {
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
    ready(heap.reserve(&Local, budget, 5, 2)).unwrap();
    let target = heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let proxy = ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target,
            handler: target,
        }),
    };
    let parent = heap.create_object(&Local, budget, proxy, None).unwrap();
    let id = heap
        .create_object(&Local, budget, ObjectKind::Ordinary, Some(parent))
        .unwrap();
    let prototype = heap.intrinsic(Intrinsic::NumberFormatPrototype).unwrap();
    let locale = heap.intern(&Local, budget, &b"en".map(u16::from)).unwrap();
    let formatter = ObjectKind::NumberFormat {
        locale,
        options: Default::default(),
        bound: None,
    };
    let created = heap
        .create_object(&Local, budget, formatter, Some(prototype))
        .unwrap();
    (heap, id, created)
}

/// The prototype reply can install a permanent property only on the issuing
/// heap, even with a shared account and identical object and symbol indices.
#[test]
fn fallback_after_proxy_reply() {
    let mut budget = Budget::new(&Policy::permissive());
    let (mut heap, id, created) = receiver(&mut budget);
    let (mut other, peer, duplicate) = receiver(&mut budget);
    assert_eq!(id, peer);
    assert_eq!(created, duplicate);
    let searched = heap.intrinsic(Intrinsic::NumberFormatPrototype).unwrap();
    let intl = heap.intrinsic(Intrinsic::Intl).unwrap();
    let ObjectKind::Intl { fallback } = heap.kind(intl).unwrap() else {
        panic!()
    };
    let key = PropertyKey::Symbol(fallback);
    let call = Call {
        receiver: Value::Object(id),
        new_target: None,
        args: &[],
    };
    let request = Request::Chain(ChainReceiver::new(call), created);
    let Step::Invoke(CallStep::Call {
        resume: pending, ..
    }) = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        Formatter::Number,
        request,
    ))
    .unwrap()
    else {
        panic!("expected proxy prototype lookup")
    };
    let reply = Value::Object(searched);
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        ready(resume(&Local, &mut budget, &mut other, pending, reply)),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert!(other.own(&Local, &mut budget, peer, key).unwrap().is_none());
    let step = ready(resume(&Local, &mut budget, &mut heap, pending, reply)).unwrap();
    assert!(
        matches!(step, Step::Invoke(CallStep::Complete(BuiltinStep::Return(value))) if value == Value::Object(id))
    );
    let desc = heap.own(&Local, &mut budget, id, key).unwrap().unwrap();
    assert!(!desc.configurable);
}
