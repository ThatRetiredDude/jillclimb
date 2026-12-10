//! Failures at the typed array constructor boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_buffers::Buffers;
use jillclimb_call::BuiltinStep::{Error, Throw};
use jillclimb_call::CallStep::{Complete, Forward};
use jillclimb_call::ErrorKind;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_typed_create::{Creation, Source};
use jillclimb_typed_species::{Request, Resume, begin, construct};
use jillclimb_value::{ObjectId, Value};
use jillclimb_view_access::Views;

fn with_views<T>(policy: &Policy, test: impl FnOnce(&mut Views<'_, Local>) -> T) -> T {
    let mut budget = Budget::new(policy);
    test(&mut Views {
        host: &Local,
        heap: &mut ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap(),
        budget: &mut budget,
        buffers: &mut Buffers::new(),
        integers: &mut BigInts::new(),
    })
}

fn pending(views: &mut Views<'_, Local>) -> Resume {
    let callee = views.heap.intrinsic(Intrinsic::Object).unwrap();
    let step = construct(views, callee, Length::new(0).unwrap()).unwrap();
    let Forward { resume, .. } = step else {
        panic!("{step:?}");
    };
    resume
}

/// Wrong brands and primitive returns produce guest errors. An invalid
/// reference faults on either completion path, including a throw.
#[test]
fn checked_completions() {
    for policy in [Policy::default(), Policy::permissive()] {
        with_views(&policy, |views| {
            let slots = views.heap.slot_count().unwrap();
            let object = views.heap.intrinsic(Intrinsic::Object).unwrap();
            let step = ready(begin(
                views,
                object,
                Request::Length(Length::new(0).unwrap()),
            ));
            assert!(matches!(step, Ok(Complete(Error(ErrorKind::Type)))));
            let resume = pending(views);
            for value in [Value::Null, Value::Object(object)] {
                assert!(matches!(
                    ready(resume.resume(views, Ok(value))),
                    Ok(Complete(Error(ErrorKind::Type)))
                ));
                assert!(matches!(
                    ready(resume.resume(views, Err(value))),
                    Ok(Complete(Throw(error))) if error == value
                ));
            }
            let invalid = Value::Object(ObjectId::new(slots));
            for result in [Ok(invalid), Err(invalid)] {
                assert!(matches!(
                    ready(resume.resume(views, result)),
                    Err(Fault::InvalidState)
                ));
            }
            assert_eq!(views.heap.slot_count().unwrap(), slots);
        });
    }
}

/// Resumption spends exactly one unit before inspecting the result.
/// Exhaustion stays latched and cannot be replaced by a guest throw.
#[test]
fn fuel_before_completion() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let before = with_views(&policy, |views| {
            pending(views);
            views.budget.used(Resource::Fuel)
        });
        for extra in [0, 1] {
            policy.set(Resource::Fuel, Limit::Finite(before + extra));
            with_views(&policy, |views| {
                let resume = pending(views);
                assert_eq!(views.budget.used(Resource::Fuel), before);
                let result = ready(resume.resume(views, Err(Value::Null)));
                if extra == 0 {
                    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                } else {
                    assert!(matches!(result, Ok(Complete(Throw(Value::Null)))));
                }
                assert_eq!(views.budget.used(Resource::Fuel), before + extra);
                let invalid = Value::Object(ObjectId::new(views.heap.slot_count().unwrap()));
                assert!(matches!(
                    ready(resume.resume(views, Err(invalid))),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
            });
        }
    }
}

/// An intrinsic allocation beyond the memory limit leaves the source
/// intact and publishes neither a buffer nor an array.
#[test]
fn intrinsic_allocation_limit() {
    const MEMORY: usize = 2 * 1024 * 1024;
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::MemoryBytes, Limit::Finite(MEMORY));
        with_views(&policy, |views| {
            let source = Creation::Allocate {
                prototype: views
                    .heap
                    .intrinsic(Intrinsic::Uint8ArrayPrototype)
                    .unwrap(),
                element: ElementType::Uint8,
                length: 1,
                source: Source::List(&[Value::Number(47.0)]),
            };
            let id = ready(source.finish(views)).unwrap();
            let memory = views.budget.used(Resource::MemoryBytes);
            let slots = views.heap.slot_count().unwrap();
            let buffers = views.buffers.count();
            let backing = views.indexed(id).unwrap().backing.id;
            let request = Request::Length(Length::new(MEMORY).unwrap());
            let result = ready(begin(views, id, request));
            assert!(matches!(
                result,
                Err(Fault::Exhausted(Resource::MemoryBytes))
            ));
            assert_eq!(views.budget.used(Resource::MemoryBytes), memory);
            assert_eq!(views.heap.slot_count().unwrap(), slots);
            assert_eq!(views.buffers.count(), buffers);
            assert_eq!(views.indexed(id).unwrap().backing.id, backing);
            assert_eq!(views.length(id).unwrap().unwrap().get(), 1);
            assert_eq!(views.buffers.get(backing).unwrap().1, &[47]);
        });
    }
}
