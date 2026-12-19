#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, WellKnownSymbol};
use jillclimb_object_tag::{begin, resume};
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{PropertyKey, Value};

/// Data tags discard unobservable wrappers. A tag getter receives the
/// boxed primitive even if the getter ultimately throws or returns a number.
#[test]
fn primitive_identity() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 16;
    ready(heap.reserve(&Local, &mut budget, count, 64)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let proto = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::NumberPrototype, proto)
        .unwrap();
    let tag = heap
        .create_well_known(&Local, &mut budget, WellKnownSymbol::ToStringTag)
        .unwrap();
    let expected = heap
        .intern_str(&Local, &mut budget, "[object Number]")
        .unwrap();
    let slots = heap.slot_count().unwrap();
    let result = ready(begin(&Local, &mut budget, &mut heap, Value::Number(7.0))).unwrap();
    let CallStep::Complete(BuiltinStep::Return(value)) = result else {
        panic!()
    };
    assert_eq!(value, Value::String(expected));
    assert_eq!(heap.slot_count().unwrap(), slots);
    let hook = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Object(ObjectMethod::ToString)),
            None,
        )
        .unwrap();
    let desc = Partial {
        change: Change::Getter(Some(hook)),
        ..Partial::default()
    };
    assert!(
        heap.define(&Local, &mut budget, proto, PropertyKey::Symbol(tag), desc)
            .unwrap()
    );
    let result = ready(begin(&Local, &mut budget, &mut heap, Value::Number(7.0))).unwrap();
    let CallStep::Call {
        callee,
        receiver: Value::Object(boxed),
        args: Arguments::None,
        resume: next,
    } = result
    else {
        panic!()
    };
    assert_eq!(callee, hook);
    assert!(matches!(heap.kind(boxed).unwrap(), ObjectKind::Number(7.0)));
    let result = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        Err(Value::Object(boxed)),
    ))
    .unwrap();
    let CallStep::Complete(BuiltinStep::Throw(reason)) = result else {
        panic!()
    };
    assert_eq!(reason, Value::Object(boxed));
    let result = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        Ok(Value::Number(1.0)),
    ))
    .unwrap();
    let CallStep::Complete(BuiltinStep::Return(value)) = result else {
        panic!()
    };
    assert_eq!(value, Value::String(expected));
}

/// Revocation precedes tag lookup. A trap returning a non-string
/// falls back to the array brand captured before the trap ran.
#[test]
fn proxy_tag() {
    use jillclimb_heap::{ProxyKind, ProxySlots};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 8, 0)).unwrap();
    let handler = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let target = heap.intrinsic(Intrinsic::ArrayPrototype).unwrap();
    let (proxy, revoker) = heap
        .create_revocable_proxy(
            &Local,
            &mut budget,
            ProxyKind::Object,
            ProxySlots { target, handler },
            None,
        )
        .unwrap();
    let source = Value::Object(proxy);
    let step = ready(begin(&Local, &mut budget, &mut heap, source)).unwrap();
    let CallStep::Call {
        callee,
        args,
        resume: next,
        ..
    } = step
    else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(callee, heap.intrinsic(Intrinsic::ReflectGet).unwrap());
    let key = Value::Symbol(heap.well_known(WellKnownSymbol::ToStringTag).unwrap());
    assert_eq!(args.as_ref(), [source, key, source]);
    heap.revoke_proxy(&Local, &mut budget, revoker).unwrap();
    let tag = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        Ok(Value::Null),
    ))
    .unwrap();
    let CallStep::Complete(BuiltinStep::Return(Value::String(id))) = tag else {
        panic!()
    };
    assert_eq!(heap.string(id).unwrap(), b"[object Array]".map(u16::from));
    let step = ready(begin(&Local, &mut budget, &mut heap, source)).unwrap();
    assert!(matches!(
        step,
        CallStep::Complete(BuiltinStep::Error(jillclimb_call::ErrorKind::Type))
    ));
}

/// Equal string slots paid by one budget cannot redirect a tag getter reply.
#[test]
fn getter_keeps_its_heap() {
    let mut budget = Budget::new(&Policy::default());
    let mut make = |text: &str| {
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 8, 32)).unwrap();
        let tag = heap.intern_str(&Local, &mut budget, text).unwrap();
        let obj = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToStringTag).unwrap());
        let hook = heap.intrinsic(Intrinsic::ReflectGet).unwrap();
        let desc = Partial {
            change: Change::Getter(Some(hook)),
            ..Partial::default()
        };
        assert!(heap.define(&Local, &mut budget, obj, key, desc).unwrap());
        let CallStep::Call { resume, .. } =
            ready(begin(&Local, &mut budget, &mut heap, Value::Object(obj))).unwrap()
        else {
            panic!()
        };
        (heap, tag, resume)
    };
    let (mut first, tag, next) = make("Allowed");
    let (mut other, alias, _) = make("Refused");
    assert_eq!(tag, alias);
    let fuel = budget.used(Resource::Fuel);
    let slots = other.slot_count().unwrap();
    let mut foreign = Budget::new(&Policy::default());
    for reply in [Ok(Value::String(tag)), Err(Value::String(tag))] {
        assert!(matches!(
            ready(resume(&Local, &mut budget, &mut other, next, reply)),
            Err(Fault::InvalidState)
        ));
        assert!(matches!(
            ready(resume(&Local, &mut foreign, &mut first, next, reply)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(foreign.used(Resource::Fuel), 0);
    assert_eq!(other.slot_count().unwrap(), slots);
    let CallStep::Complete(BuiltinStep::Return(Value::String(got))) = ready(resume(
        &Local,
        &mut budget,
        &mut first,
        next,
        Ok(Value::String(tag)),
    ))
    .unwrap() else {
        panic!()
    };
    assert_eq!(
        first.string(got).unwrap(),
        b"[object Allowed]".map(u16::from)
    );
}
