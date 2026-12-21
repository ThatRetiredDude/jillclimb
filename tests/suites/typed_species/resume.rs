//! Failures at the typed array constructor boundary.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bigint_store::BigInts;
use jillclimb_binary::ElementType;
use jillclimb_buffers::Buffers;
use jillclimb_call::BuiltinStep::{Error, Return, Throw};
use jillclimb_call::CallStep::{Complete, Forward};
use jillclimb_call::{Call, CallStep, ErrorKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_typed_create::Layout;
use jillclimb_typed_index::Index;
use jillclimb_typed_slice::Method;
use jillclimb_typed_species::{Request, Resume, begin, construct};
use jillclimb_value::{ObjectId, PropertyKey, Value};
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
            let source = Layout {
                prototype: views
                    .heap
                    .intrinsic(Intrinsic::Uint8ArrayPrototype)
                    .unwrap(),
                element: ElementType::Uint8,
            }
            .list(views, &[Value::Number(47.0)])
            .unwrap();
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

fn slice_arrays(views: &mut Views<'_, Local>, byte: f64) -> (ObjectId, ObjectId) {
    let layout = Layout {
        prototype: views
            .heap
            .intrinsic(Intrinsic::Uint8ArrayPrototype)
            .unwrap(),
        element: ElementType::Uint8,
    };
    let source = ready(
        layout
            .list(views, &[Value::Number(byte)])
            .unwrap()
            .finish(views),
    )
    .unwrap();
    let destination = ready(layout.zeros(views, 1).unwrap().finish(views)).unwrap();
    ready(views.heap.reserve(&Local, views.budget, 4, 0)).unwrap();
    let constructor = views
        .heap
        .find(&Local, views.budget, &b"constructor".map(u16::from))
        .unwrap()
        .unwrap();
    let species = views.heap.well_known(WellKnownSymbol::Species).unwrap();
    let get = views.heap.intrinsic(Intrinsic::Object).unwrap();
    let property = Descriptor {
        kind: Kind::Accessor {
            get: Some(get),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    for key in [
        PropertyKey::String(constructor),
        PropertyKey::Symbol(species),
    ] {
        assert!(
            views
                .heap
                .define(&Local, views.budget, source, key, property.into())
                .unwrap()
        );
    }
    (source, destination)
}

/// Neither getter nor the constructor may redirect a slice into a peer's
/// equal-index array. Refusal must precede fuel and writes and allow retry.
#[test]
fn slice_keeps_its_heap_through_construction() {
    with_views(&Policy::default(), |views| {
        let (source, destination) = slice_arrays(views, 23.0);
        let constructor = views.heap.intrinsic(Intrinsic::Object).unwrap();
        let call = Call {
            receiver: Value::Object(source),
            new_target: None,
            args: &[],
        };
        let CallStep::Call { resume: first, .. } = ready(Method::Slice.begin(views, call)).unwrap()
        else {
            panic!("expected constructor getter");
        };
        let CallStep::Call { resume: second, .. } =
            ready(first.resume(views, Ok(Value::Object(source)))).unwrap()
        else {
            panic!("expected species getter");
        };
        let Forward {
            resume: created, ..
        } = ready(second.resume(views, Ok(Value::Object(constructor)))).unwrap()
        else {
            panic!("expected construction");
        };
        with_views(&Policy::default(), |peer| {
            assert_eq!(slice_arrays(peer, 51.0), (source, destination));
            for (next, id) in [
                (created, destination),
                (second, constructor),
                (first, source),
            ] {
                for reply in [Ok(Value::Object(id)), Err(Value::Object(id))] {
                    let fuel = peer.budget.used(Resource::Fuel);
                    let result = ready(next.resume(peer, reply));
                    let after = peer.budget.used(Resource::Fuel);
                    assert_eq!(
                        ready(peer.get(destination, Index::At(0))).unwrap(),
                        Some(Value::Number(0.0))
                    );
                    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
                    assert_eq!(after, fuel);
                }
            }
        });
        // Even on the right heap, a new payer cannot supply the constructor reply.
        let mut fresh = Budget::new(&Policy::default());
        let mut unpaid = Views {
            host: views.host,
            heap: views.heap,
            budget: &mut fresh,
            buffers: views.buffers,
            integers: views.integers,
        };
        let foreign = ready(created.resume(&mut unpaid, Err(Value::Null)));
        assert!(matches!(foreign, Err(Fault::InvalidState)));
        assert_eq!(fresh.used(Resource::Fuel), 0);
        let result = ready(created.resume(views, Ok(Value::Object(destination)))).unwrap();
        assert!(matches!(result, Complete(Return(Value::Object(id))) if id == destination));
        assert_eq!(
            ready(views.get(destination, Index::At(0))).unwrap(),
            Some(Value::Number(23.0))
        );
    });
}

/// Matching object and buffer IDs cannot redirect a prepared copy to
/// different bytes. Refusal precedes reservation and leaves both arrays live.
#[test]
fn copied_view_keeps_its_source() {
    with_views(&Policy::default(), |views| {
        let (source, _) = slice_arrays(views, 23.0);
        let layout = Layout {
            prototype: views
                .heap
                .intrinsic(Intrinsic::Uint8ArrayPrototype)
                .unwrap(),
            element: ElementType::Uint8,
        };
        let copy = layout.copy(views, source).unwrap();
        with_views(&Policy::default(), |peer| {
            assert_eq!(slice_arrays(peer, 51.0).0, source);
            let fuel = peer.budget.used(Resource::Fuel);
            let bytes = peer.budget.used(Resource::MemoryBytes);
            let error = match ready(copy.finish(peer)) {
                Ok(id) => panic!("copied {:?}", ready(peer.get(id, Index::At(0)))),
                Err(error) => error,
            };
            assert!(matches!(error.completion(), Err(Fault::InvalidState)));
            assert_eq!(peer.budget.used(Resource::Fuel), fuel);
            assert_eq!(peer.budget.used(Resource::MemoryBytes), bytes);
        });
        let copy = layout.copy(views, source).unwrap();
        let id = ready(copy.finish(views)).unwrap();
        assert_eq!(
            ready(views.get(id, Index::At(0))).unwrap(),
            Some(Value::Number(23.0))
        );
    });
}

/// The same payer can own integer tables with conflicting values at one slot.
#[test]
fn element_list_keeps_its_integer_table() {
    with_views(&Policy::default(), |views| {
        let layout = Layout {
            prototype: views
                .heap
                .intrinsic(Intrinsic::BigUint64ArrayPrototype)
                .unwrap(),
            element: ElementType::BigUint64,
        };
        let mut peer = BigInts::new();
        let id = ready(views.integers.intern64(&Local, views.budget, 23, false)).unwrap();
        let rival = ready(peer.intern64(&Local, views.budget, 51, false)).unwrap();
        assert_eq!(id.index(), rival.index());
        assert_ne!(id, rival);
        let values = [Value::BigInt(id)];
        let plan = layout.list(views, &values).unwrap();
        core::mem::swap(views.integers, &mut peer);
        let bytes = views.budget.used(Resource::MemoryBytes);
        let fuel = views.budget.used(Resource::Fuel);
        let error = ready(plan.finish(views)).unwrap_err();
        assert!(matches!(error.completion(), Err(Fault::InvalidState)));
        assert_eq!(views.budget.used(Resource::MemoryBytes), bytes);
        assert_eq!(views.budget.used(Resource::Fuel), fuel);
        core::mem::swap(views.integers, &mut peer);
        let plan = layout.list(views, &values).unwrap();
        let copy = ready(plan.finish(views)).unwrap();
        assert_eq!(
            ready(views.get(copy, Index::At(0))).unwrap(),
            Some(values[0])
        );
    });
}
