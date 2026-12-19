//! Publication of primitive receivers and arrays across fuel boundaries.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{PropertyKey, Value};

fn heap(budget: &mut OwnedBudget) -> OwnedHeap<Local> {
    let mut setup = budget.host_setup();
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, setup.budget())).unwrap();
    ready(heap.reserve(&Local, setup.budget(), 64, 64)).unwrap();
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
                        &Local,
                        budget,
                        heap,
                        jillclimb_array_splice::Method::ToSpliced,
                        call,
                    ))
                    .map(|step| step.map_resume(|_| ()))
                }
            };
            let mut budget = Budget::new(&policy);
            let outcome = invoke(&mut heap(&mut budget), &mut budget).unwrap();
            assert!(matches!(
                outcome,
                CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
            ));
            let fuel = budget.used(Resource::Fuel);

            let mut limited = policy.clone();
            for cut in 0..fuel {
                limited.set(Resource::Fuel, Limit::Finite(cut));
                let mut budget = Budget::new(&limited);
                let mut live = heap(&mut budget);
                let before = live.slot_count().unwrap();
                let result = invoke(&mut live, &mut budget);
                assert!(
                    matches!(result, Err(Fault::Exhausted(Resource::Fuel))),
                    "{method:?} cut {cut}"
                );
                assert_eq!(live.slot_count().unwrap(), before, "{method:?} cut {cut}");
            }
            limited.set(Resource::Fuel, Limit::Finite(fuel));
            let mut budget = Budget::new(&limited);
            let result = invoke(&mut heap(&mut budget), &mut budget).unwrap();
            assert!(matches!(
                result,
                CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
            ));
        }
    }
}

/// A splice keeps its sole insertion across a getter and rejects shorter frames.
#[test]
fn insertion_window() {
    let mut budget = Budget::new(&Policy::default());
    let mut live = heap(&mut budget);
    let id = live
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = live.intern_str(&Local, &mut budget, "length").unwrap();
    let length = Descriptor {
        kind: Kind::Accessor {
            get: Some(live.intrinsic(Intrinsic::Object).unwrap()),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    assert!(
        live.define(
            &Local,
            &mut budget,
            id,
            PropertyKey::String(key),
            length.into()
        )
        .unwrap()
    );
    let call = Call {
        receiver: Value::Object(id),
        args: &[Value::Number(0.0), Value::Number(0.0), Value::Number(13.0)],
        new_target: None,
    };
    let CallStep::Call { resume, .. } = ready(jillclimb_array_splice::begin(
        &Local,
        &mut budget,
        &mut live,
        jillclimb_array_splice::Method::ToSpliced,
        call,
    ))
    .unwrap() else {
        panic!("missing length getter")
    };
    let fuel = budget.used(Resource::Fuel);
    let slots = live.slot_count().unwrap();
    let reply = Ok(Value::Number(0.0));
    let wrong = ready(jillclimb_array_splice::resume(
        &Local,
        &mut budget,
        &mut live,
        resume,
        &[],
        reply,
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    assert_eq!(budget.used(Resource::Fuel), fuel);
    assert_eq!(live.slot_count().unwrap(), slots);
    let mut other = Budget::new(&Policy::default());
    let mut peer = heap(&mut other);
    let credit = other.used(Resource::Fuel);
    for result in [reply, Err(Value::Null)] {
        assert!(matches!(
            ready(jillclimb_array_splice::resume(
                &Local, &mut other, &mut peer, resume, call.args, result,
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(other.used(Resource::Fuel), credit);
    }
    let step = ready(jillclimb_array_splice::resume(
        &Local,
        &mut budget,
        &mut live,
        resume,
        &[Value::Number(1.0), Value::Null, Value::Number(99.0)],
        reply,
    ))
    .unwrap();
    let CallStep::Complete(BuiltinStep::Return(Value::Object(result))) = step else {
        panic!("missing copied array");
    };
    assert!(matches!(
        live.kind(result).unwrap(),
        ObjectKind::Array { length: 1, .. }
    ));
    let first = live
        .own_units(&Local, &mut budget, result, &[48])
        .unwrap()
        .unwrap();
    assert!(
        matches!(
            first.kind,
            Kind::Data {
                value: Value::Number(13.0),
                ..
            }
        ),
        "{first:?}"
    );
}
