//! Conversion requests and continuations with an isolated realm heap.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::BuiltinStep::{Return, Throw};
use jillclimb_call::CallStep::{Call, Complete};
use jillclimb_heap::ObjectKind;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Policy};
use jillclimb_property::{Descriptor, Partial};
use jillclimb_value::{BigIntId, PropertyKey, Value};

/// Converting an object once can yield a nonzero integer. Replacing the
/// public formatting method must not change the requested native function.
#[test]
fn retained_formatter() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    ready(heap.reserve(&Local, &mut budget, 5, 16)).unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let primitive = PropertyKey::Symbol(heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let getter = heap.intrinsic(Intrinsic::BigInt).unwrap();
    let formatter = heap.intrinsic(Intrinsic::BigIntToString).unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            object,
            primitive,
            Descriptor::data(Value::Object(getter)).into()
        )
        .unwrap()
    );
    let step = ready(jillclimb_text_primitive::begin(
        &Local,
        &mut budget,
        &mut heap,
        Value::Object(object),
    ))
    .unwrap();
    let Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("missing object coercion");
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, Value::Object(object));
    let [Value::String(hint)] = args.as_ref() else {
        panic!("missing hint");
    };
    assert_eq!(heap.string(*hint).unwrap(), b"string".map(u16::from));
    let prototype = heap.intrinsic(Intrinsic::BigIntPrototype).unwrap();
    let name = PropertyKey::String(heap.intern_str(&Local, &mut budget, "toString").unwrap());
    assert!(
        heap.define(
            &Local,
            &mut budget,
            prototype,
            name,
            Partial::value(Value::Object(getter))
        )
        .unwrap()
    );
    let integer = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    let step = ready(jillclimb_text_primitive::resume(
        &Local,
        &mut budget,
        &mut heap,
        resume,
        Ok(integer),
    ))
    .unwrap();
    let Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("missing formatting request");
    };
    assert_eq!(callee, formatter);
    assert_eq!(receiver, integer);
    assert!(args.as_ref().is_empty());
    assert!(matches!(
        ready(jillclimb_text_primitive::resume(
            &Local,
            &mut budget,
            &mut heap,
            resume,
            Ok(Value::Null)
        )),
        Err(Fault::InvalidState)
    ));
    let text = Value::String(heap.intern_str(&Local, &mut budget, "-77").unwrap());
    let step = ready(jillclimb_text_primitive::resume(
        &Local,
        &mut budget,
        &mut heap,
        resume,
        Ok(text),
    ))
    .unwrap();
    assert!(matches!(step, Complete(Return(value)) if value == text));
    let step = ready(jillclimb_text_primitive::resume(
        &Local,
        &mut budget,
        &mut heap,
        resume,
        Err(text),
    ))
    .unwrap();
    assert!(matches!(step, Complete(Throw(value)) if value == text));
}

/// Symbols and inline primitive spellings, including the distinguished
/// zero integer, require neither a guest call nor integer storage.
#[test]
fn inline_values() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    for value in [
        Value::BigInt(BigIntId::ZERO),
        Value::Symbol(heap.well_known(WellKnownSymbol::Iterator).unwrap()),
        Value::Number(-0.0),
        Value::Undefined,
    ] {
        let step = ready(jillclimb_text_primitive::begin(
            &Local,
            &mut budget,
            &mut heap,
            value,
        ))
        .unwrap();
        assert!(matches!(step, Complete(Return(v)) if v.same_value(value)));
    }
}

/// Formatting may return or throw a heap index. Neither a sibling on
/// the same payer nor another payer on the issuing heap may deliver it.
#[test]
fn retained_formatter_rejoins_heap_and_payer() {
    use jillclimb_policy::Resource;
    use jillclimb_text_primitive::{begin, resume};

    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let mut sibling = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let integer = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    let Call {
        resume: pending, ..
    } = ready(begin(&Local, &mut budget, &mut heap, integer)).unwrap()
    else {
        panic!("missing formatting request");
    };
    ready(heap.reserve(&Local, &mut budget, 1, 5)).unwrap();
    ready(sibling.reserve(&Local, &mut budget, 1, 5)).unwrap();
    let key = heap.intern_str(&Local, &mut budget, "73841").unwrap();
    assert_eq!(
        sibling.intern_str(&Local, &mut budget, "98236").unwrap(),
        key
    );
    let value = Value::String(key);
    let spent = budget.used(Resource::Fuel);
    let live = budget.used(Resource::MemoryBytes);
    let mut other = Budget::new(&Policy::default());
    for result in [Ok(value), Err(value)] {
        let wrong = ready(resume(&Local, &mut budget, &mut sibling, pending, result));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
        assert!(matches!(
            ready(resume(&Local, &mut other, &mut heap, pending, result)),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(budget.used(Resource::Fuel), spent);
    assert_eq!(other.used(Resource::Fuel), 0);
    let recovered = ready(resume(&Local, &mut budget, &mut heap, pending, Ok(value))).unwrap();
    assert!(matches!(recovered, Complete(Return(text)) if text == value));
    assert_eq!(budget.used(Resource::Fuel), spent + 1);
    assert_eq!(budget.used(Resource::MemoryBytes), live);
}
