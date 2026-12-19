//! Private heap state during interrupted or refused Array operations.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_dense::Method;
use jillclimb_array_edit::Method as Edit;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_value::Value;

fn fresh(policy: &Policy, text: bool) -> (OwnedBudget, OwnedHeap<Local>, Value) {
    let mut budget = Budget::new(policy);
    let mut heap = Heap::new();
    let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 16;
    ready(heap.reserve(&Local, &mut budget, count, 64)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    for name in [Intrinsic::ArrayPrototype, Intrinsic::StringPrototype] {
        let id = heap
            .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap();
        heap.install_intrinsic(name, id).unwrap();
    }
    let receiver = if text {
        Value::String(heap.intern_str(&Local, &mut budget, "ABC").unwrap())
    } else {
        Value::Object(
            heap.create_object(
                &Local,
                &mut budget,
                ObjectKind::Array {
                    length: 3,
                    writable: true,
                },
                None,
            )
            .unwrap(),
        )
    };
    (budget, heap, receiver)
}

fn arg(receiver: Value) -> Call<'static> {
    Call {
        receiver,
        new_target: None,
        args: &[Value::Number(1.0), Value::Number(0.0)],
    }
}

/// An attempted write to a primitive UTF-16 index cannot expose
/// a wrapper or call guest code. Repetition should leave no private slots.
#[test]
fn immutable_indices() {
    for policy in [Policy::default(), Policy::permissive()] {
        for method in [
            Edit::Reverse,
            Edit::Fill {
                value: Value::Number(1.0),
                start: Value::Number(0.0),
                end: Value::Undefined,
            },
            Edit::CopyWithin {
                target: Value::Number(1.0),
                start: Value::Number(0.0),
                end: Value::Undefined,
            },
        ] {
            let (mut budget, mut heap, receiver) = fresh(&policy, true);
            let before = heap.slot_count().unwrap();
            for _ in 0..8 {
                let r = ready(jillclimb_array_edit::begin(
                    &Local,
                    &mut budget,
                    &mut heap,
                    method,
                    receiver,
                ))
                .unwrap();
                assert!(matches!(
                    r,
                    CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
                ));
            }
            assert_eq!(heap.slot_count().unwrap(), before, "{method:?}");
        }
    }
}

/// Every fuel cutoff in an intrinsic copy without guest code leaves
/// the heap unchanged. The complete Array appears only at success.
#[test]
fn copies_are_atomic() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(100_000));
        for method in [Method::ToReversed, Method::With] {
            for text in [false, true] {
                let mut done = false;
                for remaining in 0..1024 {
                    let (mut budget, mut heap, receiver) = fresh(&policy, text);
                    let before = heap.slot_count().unwrap();
                    let charge = 100_000 - remaining - budget.used(Resource::Fuel);
                    budget.charge(&Local, Resource::Fuel, charge).unwrap();
                    let call = arg(receiver);
                    let mut result = ready(jillclimb_array_dense::begin(
                        &Local,
                        &mut budget,
                        &mut heap,
                        method,
                        call,
                    ));
                    if let Ok(WorkStep::Prepare { slots, resume }) = result {
                        assert_eq!(slots, 3);
                        result = ready(jillclimb_array_dense::resume(
                            &Local,
                            &mut budget,
                            &mut heap,
                            &mut [Value::Undefined; 3],
                            resume,
                            Ok(Value::Undefined),
                        ));
                    }
                    match result {
                        Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(
                            Value::Object(_),
                        )))) => {
                            done = true;
                            break;
                        }
                        Err(Fault::Exhausted(Resource::Fuel)) => {
                            assert_eq!(
                                heap.slot_count().unwrap(),
                                before,
                                "{method:?} {text} {remaining}"
                            );
                        }
                        _ => panic!("{method:?} {text}: {result:?}"),
                    }
                }
                assert!(done);
            }
        }
    }
}

/// A register window of the wrong length fails before any read or
/// allocation, and retry with the original continuation is safe.
#[test]
fn wrong_register_count() {
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut budget, mut heap, receiver) = fresh(&policy, true);
        let call = arg(receiver);
        let before = heap.slot_count().unwrap();
        let WorkStep::Prepare { slots, resume } = ready(jillclimb_array_dense::begin(
            &Local,
            &mut budget,
            &mut heap,
            Method::With,
            call,
        ))
        .unwrap() else {
            panic!()
        };
        assert_eq!(slots, 3);
        let mut registers = [Value::Undefined; 4];
        for count in [0, 2, 4] {
            let result = ready(jillclimb_array_dense::resume(
                &Local,
                &mut budget,
                &mut heap,
                &mut registers[..count],
                resume,
                Ok(Value::Undefined),
            ));
            assert!(matches!(result, Err(Fault::Capacity)));
            assert_eq!(heap.slot_count().unwrap(), before);
        }
        let result = ready(jillclimb_array_dense::resume(
            &Local,
            &mut budget,
            &mut heap,
            &mut registers[..3],
            resume,
            Ok(Value::Undefined),
        ))
        .unwrap();
        assert!(matches!(
            result,
            WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(_))))
        ));
    }
}

/// A dense copy rejects another heap or payer before billing, touching the workspace
/// or publishing a result. Its original replacement survives a valid retry.
#[test]
fn prepared_copy_belongs_to_the_origin() {
    let policy = Policy::default();
    let (mut budget, mut heap, source) = fresh(&policy, false);
    let (mut other, mut foreign, alias) = fresh(&policy, false);
    assert!(matches!((source, alias), (Value::Object(a), Value::Object(b)) if a == b));
    let WorkStep::Prepare { resume, .. } = ready(jillclimb_array_dense::begin(
        &Local,
        &mut budget,
        &mut heap,
        Method::With,
        arg(source),
    ))
    .unwrap() else {
        panic!()
    };
    let before = foreign.slot_count().unwrap();
    let fuel = other.used(Resource::Fuel);
    let mut registers = [Value::Null; 3];
    let step = ready(jillclimb_array_dense::resume(
        &Local,
        &mut other,
        &mut foreign,
        &mut registers,
        resume,
        Ok(Value::Undefined),
    ));
    assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
    assert!(registers.iter().all(|v| matches!(v, Value::Null)));
    assert_eq!(foreign.slot_count().unwrap(), before);
    assert_eq!(other.used(Resource::Fuel), fuel);
    let slots = heap.slot_count().unwrap();
    let rejected = ready(jillclimb_array_dense::begin(
        &Local,
        &mut other,
        &mut heap,
        Method::With,
        arg(source),
    ));
    assert!(matches!(rejected, Err(Fault::InvalidState)));
    assert_eq!(other.used(Resource::Fuel), fuel);
    let step = ready(jillclimb_array_dense::resume(
        &Local,
        &mut other,
        &mut heap,
        &mut registers,
        resume,
        Ok(Value::Undefined),
    ));
    assert!(matches!(step, Err(Fault::InvalidState)));
    assert_eq!(other.used(Resource::Fuel), fuel);
    assert!(registers.iter().all(|v| matches!(v, Value::Null)));
    assert_eq!(heap.slot_count().unwrap(), slots);
    let step = ready(jillclimb_array_dense::resume(
        &Local,
        &mut budget,
        &mut heap,
        &mut registers,
        resume,
        Ok(Value::Undefined),
    ))
    .unwrap();
    assert!(matches!(
        step,
        WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(_))))
    ));
    assert!(matches!(registers[1], Value::Number(0.0)));
}
