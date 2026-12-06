//! Behavior of Boolean calls, wrapper objects and brand checks.
#![cfg(test)]
#![forbid(unsafe_code)]

use boolean_builtin::call;
use call::{BuiltinStep, Call, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{BooleanMethod, Builtin, Intrinsic, WellKnownSymbol};
use policy::{Budget, Policy};
use value::Value;

/// A wrapper containing false is itself truthy. Prototype methods require
/// the receiver's own Boolean data, regardless of its prototype chain.
#[test]
fn boxed_boolean() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 3;
    ready(heap.reserve(&Local, &mut budget, slots, 0)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let prototype = heap
        .create_object(&Local, &mut budget, ObjectKind::Boolean(false), None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::BooleanPrototype, prototype)
        .unwrap();
    let ordinary = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, Some(prototype))
        .unwrap();
    let constructor = ObjectKind::Builtin(Builtin::Boolean(BooleanMethod::Constructor));
    let target = heap
        .create_object(&Local, &mut budget, constructor, None)
        .unwrap();

    let mut invoke = |method, receiver, new_target, args: &[Value]| {
        ready(call(
            &Local,
            &mut budget,
            &mut heap,
            method,
            Call {
                receiver,
                new_target,
                args,
            },
        ))
        .unwrap()
    };
    let BuiltinStep::Return(Value::Object(id)) = invoke(
        BooleanMethod::Constructor,
        Value::Undefined,
        Some(target),
        &[],
    ) else {
        panic!("expected wrapper");
    };
    let boxed = Value::Object(id);
    assert_eq!(
        invoke(BooleanMethod::Constructor, Value::Undefined, None, &[boxed]),
        BuiltinStep::Return(Value::Boolean(true))
    );
    assert_eq!(
        invoke(BooleanMethod::ValueOf, boxed, None, &[]),
        BuiltinStep::Return(Value::Boolean(false))
    );
    for method in [BooleanMethod::ToString, BooleanMethod::ValueOf] {
        assert_eq!(
            invoke(method, Value::Object(ordinary), None, &[]),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
    let BuiltinStep::Return(Value::String(text)) =
        invoke(BooleanMethod::ToString, boxed, None, &[])
    else {
        panic!("expected text");
    };
    assert_eq!(heap.string(text).unwrap(), b"false".map(u16::from));
    assert_eq!(heap.prototype(id).unwrap(), Some(prototype));
}
