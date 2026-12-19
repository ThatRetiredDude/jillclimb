#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_array_builtin::{Resume, begin, resume};
use jillclimb_call::{Arguments, BuiltinStep, Call, CallStep, Source};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{ArrayMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

fn own(heap: &Heap<Local>, budget: &mut Budget, object: ObjectId, index: usize) -> Option<Value> {
    let mut buf = [0; 20];
    let units = jillclimb_heap::index_units(index, &mut buf).unwrap();
    let desc = heap.own_units(&Local, budget, object, units).unwrap()?;
    let Kind::Data { value, .. } = desc.kind else {
        panic!("unexpected getter")
    };
    Some(value)
}

fn returned(step: CallStep<Resume>) -> ObjectId {
    let CallStep::Complete(BuiltinStep::Return(Value::Object(target))) = step else {
        panic!("unexpected {step:?}")
    };
    target
}

fn name<const N: usize>(heap: &Heap<Local>, budget: &mut Budget, text: &[u8; N]) -> PropertyKey {
    PropertyKey::String(
        heap.find(&Local, budget, &text.map(u16::from))
            .unwrap()
            .unwrap(),
    )
}

/// A negative start and omitted end copy a sparse suffix. Present
/// inherited undefined becomes an own data property. A trailing hole survives.
#[test]
fn sparse_suffix() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 16, 12)).unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let source = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 5,
                writable: true,
            },
            Some(parent),
        )
        .unwrap();
    for (object, index, value) in [(parent, 2, Value::Undefined), (source, 3, Value::Null)] {
        assert!(
            ready(jillclimb_array_write::define(
                &Local,
                &mut budget,
                &mut heap,
                object,
                index,
                value
            ))
            .unwrap()
        );
    }
    let target = returned(
        ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            ArrayMethod::Slice,
            Call {
                receiver: Value::Object(source),
                new_target: None,
                args: &[Value::Number(-3.0)],
            },
        ))
        .unwrap(),
    );
    assert_ne!(source, target);
    assert!(matches!(
        heap.kind(target).unwrap(),
        ObjectKind::Array { length: 3, .. }
    ));
    assert_eq!(own(&heap, &mut budget, target, 0), Some(Value::Undefined));
    assert_eq!(own(&heap, &mut budget, target, 1), Some(Value::Null));
    assert_eq!(own(&heap, &mut budget, target, 2), None);
}

/// Bounds convert left to right before construction. Indexed getters
/// can mutate later elements. The final length setter may throw.
#[test]
fn species_effect_order() {
    species_effect_order_with_fuel(false);
    species_effect_order_with_fuel(true);
}

fn species_effect_order_with_fuel(exhaust: bool) {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 24, 12)).unwrap();
    let source = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Array {
                length: 4,
                writable: true,
            },
            None,
        )
        .unwrap();
    let target = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let getter = heap.intrinsic(Intrinsic::Object).unwrap();
    let key = PropertyKey::String(heap.intern_index(&Local, &mut budget, 1).unwrap());
    let accessor = Descriptor {
        kind: Kind::Accessor {
            get: Some(getter),
            set: Some(getter),
        },
        ..Descriptor::data(Value::Null)
    };
    let constructor = name(&heap, &mut budget, b"constructor");
    let length = name(&heap, &mut budget, b"length");
    let method = name(&heap, &mut budget, b"valueOf");
    let species = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::Species).unwrap());
    let function = Descriptor::data(Value::Object(getter));
    for (object, key, desc) in [
        (source, constructor, Descriptor::data(Value::Object(target))),
        (source, key, accessor),
        (target, species, function),
        (target, length, accessor),
        (source, method, function),
        (target, method, function),
    ] {
        assert!(
            heap.define(&Local, &mut budget, object, key, desc.into())
                .unwrap()
        );
    }
    let call = Call {
        receiver: Value::Object(source),
        new_target: None,
        args: &[Value::Object(source), Value::Object(target)],
    };
    let mut step = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        ArrayMethod::Slice,
        call,
    ))
    .unwrap();
    for (object, bound) in [(source, 1.0), (target, 3.0)] {
        let CallStep::Call {
            callee,
            receiver,
            args: Arguments::None,
            resume: next,
        } = step
        else {
            panic!("unexpected {step:?}")
        };
        assert_eq!(callee, getter);
        assert_eq!(receiver, Value::Object(object));
        step = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            next,
            call.args,
            Ok(Value::Number(bound)),
        ))
        .unwrap();
    }
    let CallStep::Forward {
        callee,
        new_target,
        args: Source::Values(args),
        resume: next,
        ..
    } = step
    else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(callee, getter);
    assert_eq!(new_target, Some(getter));
    assert_eq!(args.as_ref(), [Value::Number(2.0)]);
    step = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        call.args,
        Ok(Value::Object(target)),
    ))
    .unwrap();
    let CallStep::Call {
        callee,
        receiver,
        args: Arguments::None,
        resume: next,
    } = step
    else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, call.receiver);
    assert!(
        ready(jillclimb_array_write::define(
            &Local,
            &mut budget,
            &mut heap,
            source,
            2,
            Value::Null
        ))
        .unwrap()
    );
    step = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        call.args,
        Ok(Value::Number(4.0)),
    ))
    .unwrap();
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume: next,
    } = step
    else {
        panic!("unexpected {step:?}")
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, Value::Object(target));
    assert_eq!(args.as_ref(), [Value::Number(2.0)]);
    assert_eq!(own(&heap, &mut budget, target, 0), Some(Value::Number(4.0)));
    assert_eq!(own(&heap, &mut budget, target, 1), Some(Value::Null));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            next,
            call.args,
            Err(Value::Null)
        ))
        .unwrap(),
        CallStep::Complete(BuiltinStep::Throw(Value::Null))
    ));
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(0));
    assert!(matches!(
        ready(resume(
            &Local,
            &mut Budget::new(&policy),
            &mut heap,
            next,
            call.args,
            Ok(Value::Null)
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
                next,
                call.args,
                Ok(Value::Null)
            )),
            Err(Fault::Exhausted(Resource::Fuel))
        ));
        return;
    }
    assert_eq!(
        returned(
            ready(resume(
                &Local,
                &mut budget,
                &mut heap,
                next,
                call.args,
                Ok(Value::Null)
            ))
            .unwrap()
        ),
        target
    );
}
