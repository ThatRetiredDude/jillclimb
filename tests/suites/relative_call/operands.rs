#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep};
use jillclimb_heap::ObjectKind;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, RelativeTimeFormatMethod};
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_relative_call::{begin, resume};
use jillclimb_value::Value;

/// Amount conversion must retain its unit and reject foreign replies before
/// charging or propagating a throw, even for equal formatter handles.
#[test]
fn conversion_owner() {
    let realm = || {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 2, 3)).unwrap();
        let prototype = heap
            .intrinsic(Intrinsic::RelativeTimeFormatPrototype)
            .unwrap();
        let formatter = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::RelativeTimeFormat(Default::default()),
                Some(prototype),
            )
            .unwrap();
        let unit = heap.intern_str(&Local, &mut budget, "day").unwrap();
        (budget, heap, Value::Object(formatter), Value::String(unit))
    };
    let (mut budget, mut heap, fmt, day) = realm();
    let (mut foreign, mut peer, other, _) = realm();
    assert_eq!(fmt, other);
    let call = Call {
        receiver: fmt,
        args: &[fmt, day],
        new_target: None,
    };
    let CallStep::Call { resume: next, .. } = ready(begin(
        &Local,
        &mut budget,
        &mut heap,
        RelativeTimeFormatMethod::Format,
        call,
    ))
    .unwrap() else {
        panic!("expected amount conversion");
    };
    let spent = foreign.used(Resource::Fuel);
    for result in [Err(fmt), Ok(Value::Null)] {
        let step = ready(resume(&Local, &mut foreign, &mut peer, next, result));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
        let step = ready(resume(&Local, &mut foreign, &mut heap, next, result));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
    }
    assert_eq!(foreign.used(Resource::Fuel), spent);
    let step = ready(resume(
        &Local,
        &mut budget,
        &mut heap,
        next,
        Ok(Value::Null),
    ))
    .unwrap();
    let CallStep::Complete(BuiltinStep::Return(Value::String(text))) = step else {
        panic!("{step:?}");
    };
    assert_eq!(
        String::from_utf16(heap.string(text).unwrap()).unwrap(),
        "in 0 days"
    );
}
