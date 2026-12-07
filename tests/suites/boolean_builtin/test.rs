//! Behavior of Boolean calls, wrapper objects and brand checks.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_boolean_builtin::{begin, call, resume};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{BooleanMethod, Builtin, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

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

/// An inherited prototype getter observes the new target as receiver.
/// A throw, forged handle or fuel fault must leave no partial wrapper.
#[test]
fn constructor_callback() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 8;
    ready(heap.reserve(&Local, &mut budget, slots, 9)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let default = heap
        .create_object(&Local, &mut budget, ObjectKind::Boolean(false), None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::BooleanPrototype, default)
        .unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let ctor = ObjectKind::Builtin(Builtin::Boolean(BooleanMethod::Constructor));
    let getter = heap.create_object(&Local, &mut budget, ctor, None).unwrap();
    let key = heap.intern_str(&Local, &mut budget, "prototype").unwrap();
    let descriptor = Partial {
        change: Change::Accessor {
            get: Some(Some(getter)),
            set: None,
        },
        ..Partial::default()
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            PropertyKey::String(key),
            descriptor
        )
        .unwrap()
    );
    let target = heap
        .create_bound_function(&Local, &mut budget, getter, Some(parent), Value::Null, &[])
        .unwrap();
    let count = heap.slot_count().unwrap();
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume: next,
    } = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        BooleanMethod::Constructor,
        Call {
            receiver: Value::Undefined,
            new_target: Some(target),
            args: &[Value::Object(default)],
        },
    ))
    .unwrap()
    else {
        panic!("missing prototype getter");
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, Value::Object(target));
    assert!(args.as_ref().is_empty());
    assert!(matches!(
        ready(resume(&Local, &mut budget, &mut heap, next, Err(receiver))),
        Ok(CallStep::Complete(BuiltinStep::Throw(thrown))) if thrown == receiver
    ));
    let invalid = Value::Object(ObjectId::new(count));
    for result in [Ok(invalid), Err(invalid)] {
        assert!(matches!(
            ready(resume(&Local, &mut budget, &mut heap, next, result)),
            Err(Fault::InvalidState)
        ));
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            next,
            Ok(receiver)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(heap.slot_count().unwrap(), count);
    for (result, expected) in [(Value::Null, default), (Value::Object(parent), parent)] {
        let CallStep::Complete(BuiltinStep::Return(Value::Object(id))) =
            ready(resume(&Local, &mut budget, &mut heap, next, Ok(result))).unwrap()
        else {
            panic!("missing wrapper");
        };
        assert_eq!(heap.prototype(id).unwrap(), Some(expected));
        assert!(matches!(heap.kind(id).unwrap(), ObjectKind::Boolean(true)));
    }
}
