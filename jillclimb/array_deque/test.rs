#![forbid(unsafe_code)]
#![cfg(test)]

use array_builtin::{Resume, begin, resume};
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{Heap, ObjectKind};
use heap_test_host::{Local, ready};
use intrinsic::{ArrayMethod, Intrinsic};
use policy::{Budget, Fault, Limit, Policy, Resource};
use property::{Descriptor, Kind};
use value::{ObjectId, PropertyKey, Value};

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(done) = step else {
        panic!("pending {step:?}")
    };
    done
}

fn run(
    heap: &mut Heap<Local>,
    budget: &mut Budget,
    method: ArrayMethod,
    object: ObjectId,
    args: &[Value],
) -> BuiltinStep {
    complete(
        ready(begin(
            &Local,
            budget,
            heap,
            method,
            Call {
                receiver: Value::Object(object),
                new_target: None,
                args,
            },
        ))
        .unwrap(),
    )
}

fn own(heap: &Heap<Local>, budget: &mut Budget, object: ObjectId, index: usize) -> Option<Value> {
    let mut buf = [0; 20];
    let key = heap::index_units(index, &mut buf).unwrap();
    let desc = heap.own_units(&Local, budget, object, key).unwrap()?;
    let Kind::Data { value, .. } = desc.kind else {
        panic!("unexpected getter")
    };
    Some(value)
}

/// Moves preserve holes, return the removed value, and retain order
/// when source and destination ranges overlap.
#[test]
fn sparse_moves() {
    use ArrayMethod::{Pop, Push, Shift, Unshift};
    use Value::{Number as N, Undefined as U};
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let array = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 2,
                writable: true,
            },
            None,
        )
        .unwrap();
    assert!(
        ready(array_write::define(
            &Local,
            &mut budget,
            &mut heap,
            array,
            1,
            N(7.0)
        ))
        .unwrap()
    );
    for (method, args, result, expected) in [
        (Push, vec![U], N(3.0), vec![None, Some(N(7.0)), Some(U)]),
        (
            Unshift,
            vec![N(1.0), N(2.0)],
            N(5.0),
            vec![Some(N(1.0)), Some(N(2.0)), None, Some(N(7.0)), Some(U)],
        ),
        (
            Shift,
            vec![],
            N(1.0),
            vec![Some(N(2.0)), None, Some(N(7.0)), Some(U)],
        ),
        (Pop, vec![], U, vec![Some(N(2.0)), None, Some(N(7.0))]),
        (Shift, vec![], N(2.0), vec![None, Some(N(7.0))]),
        (Shift, vec![], U, vec![Some(N(7.0))]),
        (Pop, vec![], N(7.0), vec![]),
        (Shift, vec![], U, vec![]),
    ] {
        assert_eq!(
            run(&mut heap, &mut budget, method, array, &args),
            BuiltinStep::Return(result)
        );
        assert_eq!(
            heap.kind(array).unwrap(),
            ObjectKind::Array {
                length: u32::try_from(expected.len()).unwrap(),
                writable: true
            }
        );
        for (index, value) in expected.into_iter().enumerate() {
            assert_eq!(own(&heap, &mut budget, array, index), value);
        }
    }
}

/// Invalid final length may throw after writing an ordinary key at 2^32−1.
/// An already read-only length rejects even an unchanged length.
#[test]
fn strict_writes() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let full = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: u32::MAX,
                writable: true,
            },
            None,
        )
        .unwrap();
    let empty = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 0,
                writable: false,
            },
            None,
        )
        .unwrap();
    assert_eq!(
        run(
            &mut heap,
            &mut budget,
            ArrayMethod::Push,
            full,
            &[Value::Null]
        ),
        BuiltinStep::Error(ErrorKind::Range)
    );
    assert_eq!(
        own(&heap, &mut budget, full, 4_294_967_295),
        Some(Value::Null)
    );
    for method in [
        ArrayMethod::Pop,
        ArrayMethod::Push,
        ArrayMethod::Shift,
        ArrayMethod::Unshift,
    ] {
        assert_eq!(
            run(&mut heap, &mut budget, method, empty, &[]),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
}

/// The getter and setter for an inherited element both receive the
/// child. A subsequent getter sees a mutation from the intervening setter.
#[test]
fn interleaved_effects() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 10, 0)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let array = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 3,
                writable: true,
            },
            Some(parent),
        )
        .unwrap();
    let hook = heap.intrinsic(Intrinsic::Object).unwrap();
    let access = Descriptor {
        kind: Kind::Accessor {
            get: Some(hook),
            set: Some(hook),
        },
        ..Descriptor::data(Value::Null)
    };
    let zero = PropertyKey::String(heap.intern_index(&Local, &mut budget, 0).unwrap());
    assert!(
        heap.define(&Local, &mut budget, parent, zero, access.into())
            .unwrap()
    );
    assert!(
        ready(array_write::define(
            &Local,
            &mut budget,
            &mut heap,
            array,
            1,
            Value::Number(4.0)
        ))
        .unwrap()
    );
    let call = Call {
        receiver: Value::Object(array),
        args: &[],
        new_target: None,
    };
    let mut step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        ArrayMethod::Shift,
        call,
    ))
    .unwrap();
    for (args, result) in [
        (vec![], Value::Number(3.0)),
        (vec![Value::Number(4.0)], Value::Null),
    ] {
        let CallStep::Call {
            callee,
            receiver,
            args: got,
            resume: state,
        } = step
        else {
            panic!("pending {step:?}")
        };
        assert_eq!(callee, hook);
        assert_eq!(receiver, call.receiver);
        assert_eq!(got.as_ref(), args);
        if !args.is_empty() {
            assert!(
                ready(array_write::define(
                    &Local,
                    &mut budget,
                    &mut heap,
                    array,
                    2,
                    Value::Number(5.0)
                ))
                .unwrap()
            );
            let mut policy = Policy::permissive();
            policy.set(Resource::Fuel, Limit::Finite(0));
            assert!(matches!(
                ready(resume(
                    &Local,
                    &mut Budget::new(&policy),
                    &mut heap,
                    state,
                    call,
                    Ok(result)
                )),
                Err(Fault::Exhausted(Resource::Fuel))
            ));
        }
        step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            state,
            call,
            Ok(result),
        ))
        .unwrap();
    }
    assert_eq!(complete(step), BuiltinStep::Return(Value::Number(3.0)));
    assert_eq!(own(&heap, &mut budget, array, 1), Some(Value::Number(5.0)));
    assert_eq!(own(&heap, &mut budget, array, 2), None);
}
