#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{Arguments, BuiltinStep, CallStep};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, WellKnownSymbol};
use jillclimb_object_tag::{begin, resume};
use jillclimb_policy::{Budget, Policy};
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
    let tag = heap.create_symbol(&Local, &mut budget, None).unwrap();
    heap.install_symbol(WellKnownSymbol::ToStringTag, tag)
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
        change: Change::Accessor {
            get: Some(Some(hook)),
            set: None,
        },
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
    let kind = ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots { target, handler }),
    };
    let proxy = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let revoker = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::ProxyRevoker(Some(proxy)),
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
