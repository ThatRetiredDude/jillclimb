//! Publication of primitive receivers and arrays across fuel boundaries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep};
use jillclimb_heap::Heap;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::ArrayMethod;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_value::Value;

fn heap(policy: &Policy) -> Heap<Local> {
    let mut setup = Budget::new(policy);
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut setup)).unwrap();
    ready(heap.reserve(&Local, &mut setup, 64, 64)).unwrap();
    heap
}

/// Without observable getters, an interrupted primitive concat or
/// empty copy-splice must publish neither a wrapper nor a partial result.
#[test]
fn atomic_receiver_and_result() {
    let call = Call {
        receiver: Value::Number(17.0),
        new_target: None,
        args: &[],
    };
    for policy in [Policy::default(), Policy::permissive()] {
        for method in [ArrayMethod::Concat, ArrayMethod::ToSpliced] {
            let invoke = |heap: &mut Heap<Local>, budget: &mut Budget| {
                if method == ArrayMethod::Concat {
                    ready(jillclimb_array_concat::begin(&Local, budget, heap, call))
                        .map(|step| step.map_resume(|_| ()))
                } else {
                    ready(jillclimb_array_splice::begin(
                        &Local, budget, heap, method, call,
                    ))
                    .map(|step| step.map_resume(|_| ()))
                }
            };
            let mut budget = Budget::new(&policy);
            let outcome = invoke(&mut heap(&policy), &mut budget).unwrap();
            assert!(matches!(
                outcome,
                CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
            ));
            let fuel = budget.used(Resource::Fuel);
            let mut live = heap(&policy);
            let before = live.slot_count().unwrap();
            let mut limited = policy.clone();
            for cut in 0..fuel {
                limited.set(Resource::Fuel, Limit::Finite(cut));
                let result = invoke(&mut live, &mut Budget::new(&limited));
                assert!(
                    matches!(result, Err(Fault::Exhausted(Resource::Fuel))),
                    "{method:?} cut {cut}"
                );
                assert_eq!(live.slot_count().unwrap(), before, "{method:?} cut {cut}");
            }
            limited.set(Resource::Fuel, Limit::Finite(fuel));
            let result = invoke(&mut live, &mut Budget::new(&limited)).unwrap();
            assert!(matches!(
                result,
                CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
            ));
        }
    }
}
