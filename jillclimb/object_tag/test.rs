#![forbid(unsafe_code)]
#![cfg(test)]

use call::{Arguments, BuiltinStep, CallStep};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{Builtin, Intrinsic, ObjectMethod, WellKnownSymbol};
use object_tag::{begin, resume};
use policy::{Budget, Policy};
use property::{Change, Partial};
use value::{PropertyKey, Value};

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
