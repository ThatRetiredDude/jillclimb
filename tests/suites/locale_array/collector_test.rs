//! Validate native frame requests and atomic locale output.

#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, WorkStep};
use jillclimb_heap::ObjectKind;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_locale_array::Service;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_value::{StringId, Value};

/// Reject invalid windows, replies and handles. At every insufficient
/// fuel limit the last register and the visible heap remain unchanged.
#[test]
fn interrupted_collection() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 32, 128)).unwrap();
        let tag = Value::String(heap.intern_str(&Local, &mut budget, "IW-il").unwrap());
        let invalid = Value::String(heap.intern_str(&Local, &mut budget, "en_bad").unwrap());
        let call = Call {
            receiver: Value::Null,
            new_target: None,
            args: &[tag],
        };
        let start = ready(Service::Canonical.begin(&Local, &mut budget, &mut heap, call)).unwrap();
        let WorkStep::Prepare { slots: 1, resume } = start else {
            panic!("{start:?}");
        };
        let slots = heap.slot_count().unwrap();
        for bad in [invalid, Value::String(StringId::new(slots))] {
            let result = ready(jillclimb_locale_list::collected(
                &Local,
                &mut budget,
                &mut heap,
                &[tag, bad],
            ));
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert_eq!(heap.slot_count().unwrap(), slots);
        }
        let mut tags = [Value::Null];
        for reply in [Ok(Value::Null), Err(Value::Undefined)] {
            let result =
                ready(resume.resume(&Local, &mut budget, &mut heap, call, &mut tags, reply));
            assert!(matches!(result, Err(Fault::InvalidState)));
            assert_eq!(tags, [Value::Null]);
        }
        for count in [0, 2] {
            let mut wrong = vec![Value::Null; count];
            assert!(matches!(
                ready(resume.resume(
                    &Local,
                    &mut budget,
                    &mut heap,
                    call,
                    &mut wrong,
                    Ok(Value::Undefined)
                )),
                Err(Fault::Capacity)
            ));
        }
        let mut spent = 0;
        loop {
            policy.set(Resource::Fuel, Limit::Finite(spent));
            let mut trial = Budget::new(&policy);
            let result = ready(resume.resume(
                &Local,
                &mut trial,
                &mut heap,
                call,
                &mut tags,
                Ok(Value::Undefined),
            ));
            match result {
                Err(Fault::Exhausted(Resource::Fuel)) => {
                    assert_eq!(tags, [Value::Null]);
                    assert_eq!(heap.slot_count().unwrap(), slots);
                    spent += 1;
                    assert!(spent < 8192);
                }
                Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Return(Value::Object(id))))) => {
                    assert_eq!(trial.used(Resource::Fuel), spent);
                    assert_eq!(tags, [tag]);
                    assert_eq!(
                        heap.kind(id).unwrap(),
                        ObjectKind::Array {
                            length: 1,
                            writable: true
                        }
                    );
                    break;
                }
                other => panic!("{other:?}"),
            }
        }
    }
}
