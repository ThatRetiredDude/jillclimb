#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_access::Get;
use jillclimb_array_copy::{Mode, Range};
use jillclimb_call::{Arguments, CallStep};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Builtin};
use jillclimb_length::Length;
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn fixture(mode: Mode) -> (Heap<Local>, Budget, Range) {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 16, 48)).unwrap();
    let mut object = || {
        heap.create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
            .unwrap()
    };
    let range = Range {
        source: object(),
        target: object(),
        from: 1,
        to: 2,
        count: 3,
        mode,
    };
    (heap, budget, range)
}

fn put(heap: &mut Heap<Local>, budget: &mut Budget, object: ObjectId, index: usize, n: f64) {
    assert!(
        ready(jillclimb_array_write::define(
            &Local,
            budget,
            heap,
            object,
            index,
            Value::Number(n)
        ))
        .unwrap()
    );
}

fn at(heap: &Heap<Local>, budget: &mut Budget, object: ObjectId, index: usize) -> Option<Value> {
    match jillclimb_access::indexed(&Local, budget, heap, object, index).unwrap()? {
        Get::Value(value) => Some(value),
        Get::Getter(_) => panic!("expected data property"),
    }
}

/// Sparse copies retain preexisting target values beneath holes. Dense
/// copies write undefined there, and moves delete the property.
#[test]
fn hole_modes() {
    use Value::Number as N;
    for (mode, expected) in [
        (Mode::Sparse, [Some(N(1.0)), Some(N(8.0)), Some(N(3.0))]),
        (
            Mode::Dense,
            [Some(N(1.0)), Some(Value::Undefined), Some(N(3.0))],
        ),
        (
            Mode::DenseReverse,
            [Some(N(3.0)), Some(Value::Undefined), Some(N(1.0))],
        ),
        (Mode::MoveForward, [Some(N(1.0)), None, Some(N(3.0))]),
        (Mode::MoveBackward, [Some(N(1.0)), None, Some(N(3.0))]),
    ] {
        let (mut heap, mut budget, range) = fixture(mode);
        put(&mut heap, &mut budget, range.source, 1, 1.0);
        put(&mut heap, &mut budget, range.source, 3, 3.0);
        put(&mut heap, &mut budget, range.target, 3, 8.0);
        assert!(
            ready(range.begin(&Local, &mut budget, &mut heap))
                .unwrap()
                .is_none()
        );
        for (i, want) in expected.into_iter().enumerate() {
            assert_eq!(at(&heap, &mut budget, range.target, i + 2), want);
        }
    }
}

/// A backwards move invokes the last getter and setter first. Their
/// changes to a later source property are visible to the next read.
#[test]
fn live_moves() {
    let (mut heap, mut budget, range) = fixture(Mode::MoveBackward);
    let func = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Array(ArrayMethod::Of)),
            None,
        )
        .unwrap();
    for (object, index) in [(range.source, 3), (range.target, 4)] {
        let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, index).unwrap());
        let desc = Descriptor {
            configurable: true,
            enumerable: true,
            kind: Kind::Accessor {
                get: Some(func),
                set: Some(func),
            },
        };
        assert!(
            heap.define(&Local, &mut budget, object, key, desc.into())
                .unwrap()
        );
    }
    let Some(CallStep::Call {
        callee,
        receiver,
        args: Arguments::None,
        resume,
    }) = ready(range.begin(&Local, &mut budget, &mut heap)).unwrap()
    else {
        panic!("getter")
    };
    assert_eq!((callee, receiver), (func, Value::Object(range.source)));
    let Some(CallStep::Call {
        callee,
        receiver,
        args: Arguments::One(v),
        resume,
    }) = ready(resume.resume(&Local, &mut budget, &mut heap, Value::Null)).unwrap()
    else {
        panic!("setter")
    };
    assert_eq!(
        (callee, receiver, v),
        (func, Value::Object(range.target), Value::Null)
    );
    put(&mut heap, &mut budget, range.source, 2, 99.0);
    assert!(
        ready(resume.resume(&Local, &mut budget, &mut heap, Value::Null))
            .unwrap()
            .is_none()
    );
    assert_eq!(
        at(&heap, &mut budget, range.target, 3),
        Some(Value::Number(99.0))
    );
}

/// Bounds are checked before any write and a sparse traversal still
/// charges fuel when every source property is absent.
#[test]
fn invalid_ranges_and_fuel() {
    let (mut heap, mut budget, range) = fixture(Mode::Sparse);
    let invalid = Range {
        to: Length::MAX.get(),
        ..range
    };
    assert!(matches!(
        ready(invalid.begin(&Local, &mut budget, &mut heap)),
        Err(Fault::InvalidState)
    ));
    let overflow = Range {
        from: usize::MAX,
        ..range
    };
    assert!(matches!(
        ready(overflow.begin(&Local, &mut budget, &mut heap)),
        Err(Fault::Overflow)
    ));
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    let mut limited = Budget::new(&policy);
    assert!(matches!(
        ready(range.begin(&Local, &mut limited, &mut heap)),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// A key just outside the input range must remain uncopied. The work to
/// prove a long gap is charged, even if no destination property is touched.
#[test]
fn sparse_gap_fuel_boundary() {
    let (mut heap, mut setup, mut range) = fixture(Mode::Sparse);
    range.count = 1_000_000;
    put(&mut heap, &mut setup, range.source, 1_000_001, 9.0);
    put(&mut heap, &mut setup, range.target, 10, 7.0);
    let mut measure = Budget::new(&Policy::default());
    assert!(
        ready(range.begin(&Local, &mut measure, &mut heap))
            .unwrap()
            .is_none()
    );
    let fuel = measure.used(Resource::Fuel);
    assert!(fuel > 0 && fuel < range.count);
    for mut policy in [Policy::default(), Policy::permissive()] {
        policy.set(Resource::Fuel, Limit::Finite(fuel - 1));
        assert!(matches!(
            ready(range.begin(&Local, &mut Budget::new(&policy), &mut heap)),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        assert!(
            ready(range.begin(&Local, &mut Budget::new(&policy), &mut heap))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            at(&heap, &mut setup, range.target, 10),
            Some(Value::Number(7.0))
        );
        assert_eq!(at(&heap, &mut setup, range.target, 1_000_002), None);
    }
}
