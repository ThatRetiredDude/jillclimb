//! Iterate across explicitly sized frame windows.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Builtin};
use jillclimb_iterator_list::{Elements, Progress, Resume};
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
    // Measure each append, then replay its short grants on the issuing payer.
    let mut cuts = vec![];
    loop {
        let limit = cuts.pop();
        let mut policy = Policy::default();
        if let Some(fuel) = limit {
            policy.set(Resource::Fuel, Limit::Finite(fuel));
        }
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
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
        let mut resume = next(
            Progress::Step(
                Elements::All
                    .direct(&Local, &mut budget, &mut heap, object)
                    .unwrap(),
            ),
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
            let result = append.resume(
                &Local,
                &mut budget,
                &heap,
                &mut registers,
                Ok(Value::Undefined),
            );
            if let Err(Fault::Exhausted(Resource::Fuel)) = result {
                assert!(limit.is_some());
                assert_eq!(registers.pop(), Some(Value::Null));
                assert_eq!(registers.as_slice(), &items[..registers.len()]);
                break;
            }
            let result = result.unwrap();
            if limit.is_none() {
                cuts.extend(start..budget.used(Resource::Fuel));
            }
            resume = next(result, object, method);
        }
        if limit.is_some() {
            assert!(registers.len() < items.len());
            if cuts.is_empty() {
                break;
            }
            continue;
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
        assert!(!cuts.is_empty());
    }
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
    let resume = next(
        Progress::Step(
            Elements::Strings
                .direct(&Local, &mut budget, &mut heap, object)
                .unwrap(),
        ),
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

/// Growth alone cannot transfer a captured string to another heap or payer.
#[test]
fn transferred_window() {
    let mut budget = Budget::new(&Policy::default());
    let mut heaps = [Heap::new(), Heap::new()];
    let mut ids = Vec::new();
    for (heap, text) in heaps.iter_mut().zip(["issued", "peer"]) {
        ready(heap.reserve(&Local, &mut budget, 32, 64)).unwrap();
        let object = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        let kind = ObjectKind::Builtin(Builtin::Array(ArrayMethod::Next));
        let step = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        let value = Value::String(heap.intern_str(&Local, &mut budget, text).unwrap());
        data(heap, &mut budget, object, "next", Value::Object(step));
        data(heap, &mut budget, object, "value", value);
        ids.push((object, step, value));
    }
    assert_eq!(ids[0], ids[1]);
    let (object, method, value) = ids[0];

    let resume = next(
        Progress::Step(
            Elements::Strings
                .direct(&Local, &mut budget, &mut heaps[0], object)
                .unwrap(),
        ),
        object,
        method,
    );
    // A staged result could capture slots that are later reused on this heap.
    let fuel = budget.used(Resource::Fuel);
    assert!(matches!(
        resume.resume(
            &Local,
            &mut budget,
            &heaps[0].batch(),
            &mut [],
            Ok(Value::Object(object))
        ),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let progress = resume
        .resume(
            &Local,
            &mut budget,
            &heaps[0],
            &mut [],
            Ok(Value::Object(object)),
        )
        .unwrap();
    let Progress::Step(WorkStep::Prepare { slots: 1, resume }) = progress else {
        panic!("{progress:?}")
    };
    let mut window = [Value::Null];
    let reply = Ok(Value::Undefined);
    let fuel = budget.used(Resource::Fuel);
    let result = resume.resume(&Local, &mut budget, &heaps[1], &mut window, reply);
    assert!(
        matches!(result, Err(Fault::InvalidState)),
        "{result:?} wrote {window:?}"
    );
    assert_eq!(window, [Value::Null]);
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let mut other = Budget::new(&Policy::default());
    let result = resume.resume(&Local, &mut other, &heaps[0], &mut window, reply);
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(window, [Value::Null]);
    assert_eq!(other.used(Resource::Fuel), 0);
    next(
        resume
            .resume(&Local, &mut budget, &heaps[0], &mut window, reply)
            .unwrap(),
        object,
        method,
    );
    assert_eq!(window, [value]);
}
