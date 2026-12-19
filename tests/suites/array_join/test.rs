#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_array_join::{Method, Render, Resume, begin};
use jillclimb_bigint_store::BigInts;
use jillclimb_buffers::Buffers;
use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_value::Value;
use jillclimb_view_access::Views;

fn prepared(
    budget: &mut Budget,
    heap: &mut Heap<Local>,
    slots: &mut [Value],
    next: Resume,
) -> Result<WorkStep<Resume>, Fault<TryReserveError>> {
    let mut views = Views {
        host: &Local,
        budget,
        heap,
        integers: &mut BigInts::new(),
        buffers: &mut Buffers::new(),
    };
    ready(jillclimb_array_join::resume(
        &mut views,
        slots,
        next,
        Ok(Value::Undefined),
    ))
}

/// Scratch space has an exact, checked width. A primitive String
/// contributes its UTF-16 code units, including unpaired surrogates.
#[test]
fn capacity_and_virtual_elements() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 1, 3)).unwrap();
    let id = heap
        .intern(&Local, &mut budget, &[0xD800, 70, 0xDC00])
        .unwrap();
    let call = Call {
        receiver: Value::String(id),
        new_target: None,
        args: &[],
    };
    let step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        Method::Render(Render::Join),
        call,
    ))
    .unwrap();
    let WorkStep::Prepare {
        slots: 3,
        resume: next,
    } = step
    else {
        panic!("unexpected {step:?}")
    };
    for n in [0, 2, 4] {
        let mut slots = vec![Value::Undefined; n];
        assert!(matches!(
            prepared(&mut budget, &mut heap, &mut slots, next,),
            Err(Fault::Capacity)
        ));
    }
    let mut slots = [Value::Undefined; 3];
    let mut other = Budget::new(&Policy::permissive());
    let mut peer = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    for (payer, owner) in [(&mut other, &mut heap), (&mut budget, &mut peer)] {
        let before = payer.used(Resource::Fuel);
        assert!(matches!(
            prepared(payer, owner, &mut slots, next),
            Err(Fault::InvalidState)
        ));
        assert_eq!(payer.used(Resource::Fuel), before);
        assert_eq!(slots, [Value::Undefined; 3]);
    }
    let step = prepared(&mut budget, &mut heap, &mut slots, next).unwrap();
    let WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::String(id)))) = step else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(heap.string(id).unwrap(), [0xD800, 44, 70, 44, 0xDC00]);
}

/// No fuel cutoff during element conversion, copying or interning
/// publishes a partial result. A fresh budget can retry the same read.
#[test]
fn unpublished_until_complete() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = jillclimb_heap::Heap::new();
        ready(heap.reserve(&Local, &mut budget, 8, 16)).unwrap();
        let array = heap
            .create_object(
                &Local,
                &mut budget,
                jillclimb_heap::ObjectKind::Array {
                    length: 2,
                    writable: true,
                },
                None,
            )
            .unwrap();
        for (index, number) in [123.0, 456.0].into_iter().enumerate() {
            assert!(
                ready(jillclimb_array_write::define(
                    &Local,
                    &mut budget,
                    &mut heap,
                    array,
                    index,
                    Value::Number(number)
                ))
                .unwrap()
            );
        }
        let call = Call {
            receiver: Value::Object(array),
            new_target: None,
            args: &[],
        };
        let before = heap.slot_count().unwrap();
        let mut complete = false;
        for fuel in 0..250 {
            let mut limited = policy.clone();
            limited.set(Resource::Fuel, Limit::Finite(fuel));
            let mut budget = Budget::new(&limited);
            let mut heap = ready(heap.duplicate(&Local, budget.host_setup().budget())).unwrap();
            // A duplicated heap has a distinct identity. Stage the same join
            // there before applying the fuel cutoff to element conversion.
            let WorkStep::Prepare {
                slots: 2,
                resume: next,
            } = ready(begin(
                &Local,
                budget.host_setup().budget(),
                &mut heap,
                Method::Render(Render::Join),
                call,
            ))
            .unwrap()
            else {
                panic!()
            };
            let result = prepared(&mut budget, &mut heap, &mut [Value::Undefined; 2], next);
            match result {
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(heap.slot_count().unwrap(), before)
                }
                Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::String(id))))) => {
                    assert_eq!(heap.string(id).unwrap(), b"123,456".map(u16::from));
                    assert_eq!(budget.used(Resource::Fuel), fuel);
                    complete = true;
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
        assert!(complete);
    }
}

/// Every terminal failure before the fallback returns must
/// discard an unobservable temporary primitive wrapper.
#[test]
fn primitive_to_string() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(100_000));
        let mut completed = false;
        for remaining in 0..2048 {
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 6;
            ready(heap.reserve(&Local, &mut budget, count, 64)).unwrap();
            heap.initialize_roots(&Local, &mut budget).unwrap();
            let proto = heap
                .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
                .unwrap();
            heap.install_intrinsic(Intrinsic::NumberPrototype, proto)
                .unwrap();
            heap.create_well_known(&Local, &mut budget, WellKnownSymbol::ToStringTag)
                .unwrap();
            let call = Call {
                receiver: Value::Number(12.0),
                new_target: None,
                args: &[],
            };
            let original = heap.slot_count().unwrap();
            let charge = 100_000 - remaining - budget.used(Resource::Fuel);
            budget.charge(&Local, Resource::Fuel, charge).unwrap();
            let result = ready(jillclimb_array_join::begin(
                &Local,
                &mut budget,
                &mut heap,
                Method::ToString,
                call,
            ));
            match result {
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(heap.slot_count().unwrap(), original, "fuel={remaining}")
                }
                Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::String(id))))) => {
                    assert_eq!(heap.string(id).unwrap(), b"[object Number]".map(u16::from));
                    assert_eq!(
                        heap.slot_count().unwrap(),
                        original + 1,
                        "only the result string"
                    );
                    completed = true;
                    break;
                }
                _ => panic!("{result:?}"),
            }
        }
        assert!(completed);
    }
}
