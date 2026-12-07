//! Iterate across explicitly sized frame windows.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Builtin};
use jillclimb_iterator_list::{Progress, Resume, begin, strings};
use jillclimb_iterator_record::Record;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn data(heap: &mut Heap<Local>, budget: &mut Budget, object: ObjectId, name: &str, value: Value) {
    let key = heap.intern_str(&Local, budget, name).unwrap();
    assert!(
        heap.define(
            &Local,
            budget,
            object,
            PropertyKey::String(key),
            Descriptor::data(value).into()
        )
        .unwrap()
    );
}

fn next(progress: Progress, object: ObjectId, method: ObjectId) -> Resume {
    let Progress::Step(WorkStep::Run(CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    })) = progress
    else {
        panic!("expected next call, got {progress:?}")
    };
    assert_eq!(callee, method);
    assert_eq!(receiver, Value::Object(object));
    assert!(args.as_ref().is_empty());
    resume
}

/// Each item requests exactly one more register. The next method and
/// earlier values survive replacement of the iterator's properties.
#[test]
fn grow_and_retain() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 32, 64)).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let kind = ObjectKind::Builtin(Builtin::Array(ArrayMethod::Next));
    let method = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    data(
        &mut heap,
        &mut budget,
        object,
        "next",
        Value::Object(method),
    );
    let first = Record::direct(&Local, &mut budget, &heap, object).unwrap();
    let mut resume = next(
        begin(&Local, &mut budget, &heap, first).unwrap(),
        object,
        method,
    );
    data(&mut heap, &mut budget, object, "next", Value::Null);
    let items = [
        Value::Object(object),
        Value::Undefined,
        Value::Object(object),
    ];
    let mut registers = Vec::new();
    for item in items {
        data(&mut heap, &mut budget, object, "value", item);
        let progress = resume
            .resume(
                &Local,
                &mut budget,
                &heap,
                &mut registers,
                Ok(Value::Object(object)),
            )
            .unwrap();
        let Progress::Step(WorkStep::Prepare {
            slots,
            resume: append,
        }) = progress
        else {
            panic!("expected growth, got {progress:?}")
        };
        assert_eq!(slots, registers.len() + 1);
        assert!(matches!(
            append.resume(
                &Local,
                &mut budget,
                &heap,
                &mut registers,
                Ok(Value::Undefined)
            ),
            Err(Fault::Capacity)
        ));
        registers.push(Value::Null);
        assert!(matches!(
            append.resume(&Local, &mut budget, &heap, &mut registers, Err(Value::Null)),
            Err(Fault::InvalidState)
        ));
        let start = budget.used(Resource::Fuel);
        let result = append
            .resume(
                &Local,
                &mut budget,
                &heap,
                &mut registers,
                Ok(Value::Undefined),
            )
            .unwrap();
        let cost = budget.used(Resource::Fuel) - start;
        for fuel in 0..cost {
            let mut policy = Policy::permissive();
            policy.set(Resource::Fuel, Limit::Finite(fuel));
            let mut window = registers.clone();
            *window.last_mut().unwrap() = Value::Null;
            assert!(matches!(
                append.resume(
                    &Local,
                    &mut Budget::new(&policy),
                    &heap,
                    &mut window,
                    Ok(Value::Undefined)
                ),
                Err(Fault::Exhausted(Resource::Fuel))
            ));
            assert_eq!(*window.last().unwrap(), Value::Null);
        }
        resume = next(result, object, method);
    }
    assert_eq!(registers, items);
    for (result, expected) in [
        (
            Err(Value::Object(object)),
            BuiltinStep::Throw(Value::Object(object)),
        ),
        (Ok(Value::Null), BuiltinStep::Error(ErrorKind::Type)),
    ] {
        let progress = resume
            .resume(&Local, &mut budget, &heap, &mut registers, result)
            .unwrap();
        assert!(
            matches!(progress, Progress::Step(WorkStep::Run(CallStep::Complete(actual))) if actual == expected)
        );
    }
    data(&mut heap, &mut budget, object, "done", Value::Boolean(true));
    let done = resume
        .resume(
            &Local,
            &mut budget,
            &heap,
            &mut registers,
            Ok(Value::Object(object)),
        )
        .unwrap();
    assert!(matches!(done, Progress::Done));
    assert_eq!(registers, items);
}

/// The first non-string closes the iterator before another growth request.
/// Its type error wins over a throw or a non-object result from return.
#[test]
fn string_list_close() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 32, 64)).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let kind = ObjectKind::Builtin(Builtin::Array(ArrayMethod::Next));
    let step = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let close = heap.create_object(&Local, &mut budget, kind, None).unwrap();
    let empty = Value::String(heap.intern_str(&Local, &mut budget, "").unwrap());
    data(&mut heap, &mut budget, object, "next", Value::Object(step));
    data(&mut heap, &mut budget, object, "value", empty);
    let first = Record::direct(&Local, &mut budget, &heap, object).unwrap();
    let resume = next(
        strings(&Local, &mut budget, &heap, first).unwrap(),
        object,
        step,
    );
    let result = Ok(Value::Object(object));
    let progress = resume
        .resume(&Local, &mut budget, &heap, &mut [], result)
        .unwrap();
    let Progress::Step(WorkStep::Prepare { slots: 1, resume }) = progress else {
        panic!("{progress:?}");
    };
    let mut registers = [Value::Undefined];
    let progress = resume
        .resume(
            &Local,
            &mut budget,
            &heap,
            &mut registers,
            Ok(Value::Undefined),
        )
        .unwrap();
    let resume = next(progress, object, step);
    data(
        &mut heap,
        &mut budget,
        object,
        "return",
        Value::Object(close),
    );
    data(
        &mut heap,
        &mut budget,
        object,
        "value",
        Value::Object(object),
    );
    let abrupt = resume
        .resume(&Local, &mut budget, &heap, &mut registers, Err(Value::Null))
        .unwrap();
    assert!(matches!(
        abrupt,
        Progress::Step(WorkStep::Run(CallStep::Complete(BuiltinStep::Throw(
            Value::Null
        ))))
    ));
    let progress = resume
        .resume(&Local, &mut budget, &heap, &mut registers, result)
        .unwrap();
    let resume = next(progress, object, close);
    for result in [result, Err(Value::Null), Ok(Value::Null)] {
        let progress = resume
            .resume(&Local, &mut budget, &heap, &mut registers, result)
            .unwrap();
        assert!(matches!(
            progress,
            Progress::Step(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(
                ErrorKind::Type
            ))))
        ));
        assert_eq!(registers, [empty]);
    }
}
