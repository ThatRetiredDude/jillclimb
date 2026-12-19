#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_builtin::{Resume, begin, resume};
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, assert_intrinsic_error, ready};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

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
    let key = jillclimb_heap::index_units(index, &mut buf).unwrap();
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
        ready(jillclimb_array_write::define(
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
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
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
    let step = run(
        &mut heap,
        &mut budget,
        ArrayMethod::Push,
        full,
        &[Value::Null],
    );
    assert_intrinsic_error(&heap, step, ErrorKind::Range);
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
    interleaved_effects_with_fuel(false);
    interleaved_effects_with_fuel(true);
}

fn interleaved_effects_with_fuel(exhaust: bool) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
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
        ready(jillclimb_array_write::define(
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
        let fuel = budget.used(Resource::Fuel);
        assert!(matches!(
            ready(resume(
                &Local,
                &mut budget,
                &mut heap,
                state,
                &[Value::Number(1.0)],
                Ok(result)
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(budget.used(Resource::Fuel), fuel);
        if !args.is_empty() {
            assert!(
                ready(jillclimb_array_write::define(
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
                    call.args,
                    Ok(result)
                )),
                Err(Fault::InvalidState)
            ));
            if exhaust {
                let Limit::Finite(limit) = budget.policy().limit(Resource::Fuel) else {
                    panic!()
                };
                let spare = limit - budget.used(Resource::Fuel);
                budget.charge(&Local, Resource::Fuel, spare).unwrap();
                assert!(matches!(
                    ready(resume(
                        &Local,
                        &mut budget,
                        &mut heap,
                        state,
                        call.args,
                        Ok(result)
                    )),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
                return;
            }
        }
        step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            state,
            call.args,
            Ok(result),
        ))
        .unwrap();
    }
    assert_eq!(complete(step), BuiltinStep::Return(Value::Number(3.0)));
    assert_eq!(own(&heap, &mut budget, array, 1), Some(Value::Number(5.0)));
    assert_eq!(own(&heap, &mut budget, array, 2), None);
}

/// Completed or refused operations with a private primitive box retain
/// neither its indexed effects nor its identity, even after repetition.
#[test]
fn private_receivers() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 2, 16)).unwrap();
        let text = Value::String(
            heap.intern_str(&Local, &mut budget, "0123456789ZY")
                .unwrap(),
        );
        let before = heap.slot_count().unwrap();
        let items = [Value::Number(7.0), Value::Null];
        for _ in 0..4 {
            for method in [
                ArrayMethod::Pop,
                ArrayMethod::Shift,
                ArrayMethod::Push,
                ArrayMethod::Unshift,
            ] {
                for receiver in [text, Value::Boolean(false)] {
                    for args in [&items[..], &[]] {
                        let call = Call {
                            receiver,
                            new_target: None,
                            args,
                        };
                        let step =
                            ready(begin(&Local, &mut budget, &mut heap, method, call)).unwrap();
                        let expected = if receiver == text {
                            BuiltinStep::Error(ErrorKind::Type)
                        } else if matches!(method, ArrayMethod::Pop | ArrayMethod::Shift) {
                            BuiltinStep::Return(Value::Undefined)
                        } else {
                            BuiltinStep::Return(Value::Number(if args.is_empty() {
                                0.0
                            } else {
                                2.0
                            }))
                        };
                        assert_eq!(complete(step), expected);
                        assert_eq!(heap.slot_count().unwrap(), before);
                    }
                }
            }
        }
    }
}

/// Fuel exhaustion at each point while writing past the immutable
/// String indices rolls back pending keys, properties and the box.
#[test]
fn interrupted_box_edits() {
    use jillclimb_intrinsic::WellKnownSymbol;
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(100_000));
        for method in [ArrayMethod::Push, ArrayMethod::Unshift] {
            let mut done = false;
            for remaining in 0..2048 {
                let mut budget = Budget::new(&policy);
                let mut heap = Heap::new();
                let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 2;
                ready(heap.reserve(&Local, &mut budget, count, 12)).unwrap();
                heap.initialize_roots(&Local, &mut budget).unwrap();
                let proto = heap
                    .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
                    .unwrap();
                heap.install_intrinsic(Intrinsic::StringPrototype, proto)
                    .unwrap();
                let text = heap
                    .intern_str(&Local, &mut budget, "0123456789AB")
                    .unwrap();
                let before = heap.slot_count().unwrap();
                let left = 100_000 - remaining - budget.used(Resource::Fuel);
                budget.charge(&Local, Resource::Fuel, left).unwrap();
                let call = Call {
                    receiver: Value::String(text),
                    new_target: None,
                    args: &[Value::Null, Value::Null],
                };
                let result = ready(begin(&Local, &mut budget, &mut heap, method, call));
                assert_eq!(heap.slot_count().unwrap(), before, "{method:?} {remaining}");
                match result {
                    Err(Fault::Exhausted(Resource::Fuel)) => {}
                    Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))) => {
                        done = true;
                        break;
                    }
                    other => panic!("{other:?}"),
                }
            }
            assert!(done);
        }
    }
}
