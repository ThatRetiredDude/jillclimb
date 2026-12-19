#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, CallStep};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, ObjectMethod};
use jillclimb_iterator_close::CloseAll;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{PropertyKey, Value};

/// Every live record closes once, even two sharing one object. Later
/// errors cannot replace the first throw in reverse close order.
#[test]
fn reverse_close() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 8, 8)).unwrap();
    let name = PropertyKey::String(heap.intern_str(&Local, &mut budget, "return").unwrap());
    let method = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Object(ObjectMethod::ToString)),
            None,
        )
        .unwrap();
    let mut make = || {
        let object = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        assert!(
            heap.define(
                &Local,
                &mut budget,
                object,
                name,
                Descriptor::data(Value::Object(method)).into()
            )
            .unwrap()
        );
        object
    };
    let first = make();
    let last = make();
    let at = |index| {
        Ok(match index {
            0 | 1 => Some(first),
            2 => None,
            3 => Some(last),
            _ => panic!("past end"),
        })
    };
    let close = CloseAll::new(4, BuiltinStep::Return(Value::Undefined));
    let mut step = ready(close.run(&Local, &mut budget, &heap, at)).unwrap();
    for expected in [last, first, first] {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        } = step
        else {
            panic!("{step:?}");
        };
        assert_eq!(callee, method);
        assert_eq!(receiver, Value::Object(expected));
        assert!(args.as_ref().is_empty());
        step = ready(
            resume
                .resume(Err(receiver))
                .run(&Local, &mut budget, &heap, at),
        )
        .unwrap();
    }
    let CallStep::Complete(result) = step else {
        panic!("{step:?}")
    };
    assert_eq!(result, BuiltinStep::Throw(Value::Object(last)));
}

/// Even inactive records consume fuel. Exhaustion escapes pending
/// guest throws before the next record can be read.
#[test]
fn charge_skips() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(1));
    let mut budget = Budget::new(&policy);
    let heap = Heap::new();
    let close = CloseAll::new(2, BuiltinStep::Throw(Value::Null));
    let result = ready(close.run(&Local, &mut budget, &heap, |index| {
        assert_eq!(index, 1);
        Ok(None)
    }));
    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
}
