//! Shared constructor and species selection across effectful reads.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bootstrap::initialize;
use jillclimb_call::{Arguments, BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Policy};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_species_constructor::{Resume, begin};
use jillclimb_value::{ObjectId, PropertyKey, Value};

const DEFAULT: Intrinsic = Intrinsic::ArrayBuffer;

fn complete(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(done) = step else {
        panic!("{step:?}")
    };
    done
}

fn constructor(heap: &Heap<Local>, budget: &mut Budget) -> PropertyKey {
    PropertyKey::String(
        heap.find(&Local, budget, &b"constructor".map(u16::from))
            .unwrap()
            .unwrap(),
    )
}

/// A missing constructor falls back, but a null constructor rejects.
/// The pristine intrinsic getter completes with its actual receiver.
#[test]
fn fallback_and_intrinsics() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 4, 0)).unwrap();
    let obj = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = constructor(&heap, &mut budget);
    let fallback = heap.intrinsic(DEFAULT).unwrap();
    let other = heap.intrinsic(Intrinsic::Uint16Array).unwrap();
    for (value, expected) in [
        (
            Value::Undefined,
            BuiltinStep::Return(Value::Object(fallback)),
        ),
        (Value::Null, BuiltinStep::Error(ErrorKind::Type)),
        (Value::Boolean(false), BuiltinStep::Error(ErrorKind::Type)),
        (
            Value::Object(other),
            BuiltinStep::Return(Value::Object(other)),
        ),
    ] {
        assert!(
            heap.define(
                &Local,
                &mut budget,
                obj,
                key,
                Descriptor::data(value).into()
            )
            .unwrap()
        );
        let step = ready(begin(&Local, &mut budget, &mut heap, obj, DEFAULT)).unwrap();
        assert_eq!(complete(step), expected);
    }
}

fn getter(step: CallStep<Resume>, owner: ObjectId) -> Resume {
    let CallStep::Call {
        receiver,
        args: Arguments::None,
        resume,
        ..
    } = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(receiver, Value::Object(owner));
    resume
}

/// The species getter is resolved after the constructor getter returns,
/// with the new owner as receiver. Throws propagate at either step.
#[test]
fn getter_order_and_throws() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 8, 0)).unwrap();
    let obj = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let owner = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let get = heap.intrinsic(Intrinsic::Object).unwrap();
    let prop = Descriptor {
        kind: Kind::Accessor {
            get: Some(get),
            set: None,
        },
        ..Descriptor::data(Value::Null)
    };
    let name = constructor(&heap, &mut budget);
    let key = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    assert!(
        heap.define(&Local, &mut budget, obj, name, prop.into())
            .unwrap()
    );
    let step = ready(begin(&Local, &mut budget, &mut heap, obj, DEFAULT)).unwrap();
    let first = getter(step, obj);
    assert!(
        heap.define(&Local, &mut budget, owner, key, prop.into())
            .unwrap()
    );
    let second = getter(
        ready(first.resume(&Local, &mut budget, &mut heap, Ok(Value::Object(owner)))).unwrap(),
        owner,
    );
    for next in [first, second] {
        let error = Value::Object(obj);
        let result = ready(next.resume(&Local, &mut budget, &mut heap, Err(error))).unwrap();
        assert_eq!(complete(result), BuiltinStep::Throw(error));
    }
    let fallback = Value::Object(heap.intrinsic(DEFAULT).unwrap());
    for (result, expected) in [
        (Value::Null, BuiltinStep::Return(fallback)),
        (Value::Object(get), BuiltinStep::Return(Value::Object(get))),
        (Value::Object(owner), BuiltinStep::Error(ErrorKind::Type)),
        (Value::Number(5.), BuiltinStep::Error(ErrorKind::Type)),
    ] {
        let step = ready(second.resume(&Local, &mut budget, &mut heap, Ok(result))).unwrap();
        assert_eq!(complete(step), expected);
    }
}
