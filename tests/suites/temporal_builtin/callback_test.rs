#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_bigint_store::BigInts;
use jillclimb_call::{BuiltinStep, Call, CallStep};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{
    Builtin, DurationFormatMethod, InstantMethod, Intrinsic, ZonedDateTimeMethod,
};
use jillclimb_policy::{Budget, Fault, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_temporal_builtin::{begin, resume};
use jillclimb_value::{PropertyKey, Value};

/// A prototype reply must use the constructor's own heap, locales and options.
#[test]
fn constructor_reply() {
    let builtin = Builtin::DurationFormat(DurationFormatMethod::Constructor);
    let make = || {
        let mut budget = Budget::new(&Policy::default());
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 16, 64)).unwrap();
        let getter = heap.intrinsic(Intrinsic::Number).unwrap();
        let target = heap
            .create_bound_function(&Local, &mut budget, getter, None, Value::Undefined, &[])
            .unwrap();
        let key = heap.intern_str(&Local, &mut budget, "prototype").unwrap();
        let desc = Partial {
            change: Change::Getter(Some(getter)),
            ..Partial::default()
        };
        assert!(
            heap.define(&Local, &mut budget, target, PropertyKey::String(key), desc)
                .unwrap()
        );
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(target),
            args: &[],
        };
        let mut integers = BigInts::new();
        let CallStep::Call { resume, .. } = ready(begin(
            &Local,
            &mut budget,
            &mut heap,
            &mut integers,
            builtin,
            call,
        ))
        .unwrap() else {
            panic!("missing prototype getter")
        };
        (budget, heap, integers, call, resume, getter)
    };
    let mut a = make();
    let mut b = make();
    let (_, _, _, original, next, _) = a;
    let (_, _, _, duplicate, _, _) = b;
    assert_eq!(original.new_target, duplicate.new_target);
    let (budget, heap, integers, _, _, id) = &mut b;
    for value in [Ok(Value::Object(*id)), Err(Value::Null)] {
        let fuel = budget.used(Resource::Fuel);
        let bytes = budget.used(Resource::MemoryBytes);
        let result = ready(resume(&Local, budget, heap, integers, next, value));
        assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
    // A matching heap still cannot charge the other heap's payer.
    let (budget, ..) = &mut b;
    let (_, heap, integers, ..) = &mut a;
    let fuel = budget.used(Resource::Fuel);
    let result = ready(begin(&Local, budget, heap, integers, builtin, original));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let result = ready(resume(
        &Local,
        budget,
        heap,
        integers,
        next,
        Err(Value::Null),
    ));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(budget.used(Resource::Fuel), fuel);
    for (mut budget, mut heap, mut integers, _, next, id) in [a, b] {
        let result = ready(resume(
            &Local,
            &mut budget,
            &mut heap,
            &mut integers,
            next,
            Ok(Value::Object(id)),
        ))
        .unwrap();
        assert!(
            matches!(
                result,
                CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
            ),
            "{result:?}"
        );
    }
}

/// Equal `BigInt` indices from different payers must not replace an epoch.
#[test]
fn epoch_payer() {
    let budget = &mut Budget::new(&Policy::default());
    let heap = &mut ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
    let integers = &mut BigInts::new();
    let id = ready(integers.intern_i128(&Local, budget, 7)).unwrap();
    let mut other = Budget::new(&Policy::default());
    let foreign = &mut BigInts::new();
    let rival = ready(foreign.intern_i128(&Local, &mut other, i128::MAX)).unwrap();
    assert_eq!(id.index(), rival.index());
    assert_ne!(id, rival);
    let instant = Builtin::Instant(InstantMethod::FromEpochNanoseconds);
    let call = Call {
        new_target: None,
        receiver: Value::Undefined,
        args: &[Value::BigInt(id)],
    };
    let fuel = budget.used(Resource::Fuel);
    let mismatch = ready(begin(&Local, budget, heap, foreign, instant, call));
    assert!(matches!(mismatch, Err(Fault::InvalidState)), "{mismatch:?}");
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let number = heap.intrinsic(Intrinsic::Number).unwrap();
    let call = Call {
        args: &[Value::Object(number)],
        ..call
    };
    let CallStep::Call { resume: next, .. } =
        ready(begin(&Local, budget, heap, integers, instant, call)).unwrap()
    else {
        panic!("missing epoch conversion")
    };
    let fuel = budget.used(Resource::Fuel);
    let value = Ok(Value::BigInt(id));
    let mismatch = ready(resume(&Local, budget, heap, foreign, next, value));
    assert!(matches!(mismatch, Err(Fault::InvalidState)), "{mismatch:?}");
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let peer = &mut BigInts::new();
    let rival = ready(peer.intern_i128(&Local, budget, i128::MAX)).unwrap();
    assert_eq!(id.index(), rival.index());
    assert_ne!(id, rival);
    let fuel = budget.used(Resource::Fuel);
    let bytes = budget.used(Resource::MemoryBytes);
    for reply in [value, Err(Value::BigInt(id))] {
        let mismatch = ready(resume(&Local, budget, heap, peer, next, reply));
        assert!(matches!(mismatch, Err(Fault::InvalidState)), "{mismatch:?}");
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
    let CallStep::Complete(BuiltinStep::Return(receiver @ Value::Object(_))) =
        ready(resume(&Local, budget, heap, integers, next, value)).unwrap()
    else {
        panic!("missing instant")
    };

    // A method getter can spend fuel rendering the wrong decimal, or
    // throw a handle whose value depends on which table receives it.
    ready(heap.reserve(&Local, budget, 16, 64)).unwrap();
    let key = heap
        .intern_str(&Local, budget, "fractionalSecondDigits")
        .unwrap();
    let getter = Partial {
        change: Change::Getter(Some(number)),
        ..Partial::default()
    };
    assert!(
        heap.define(&Local, budget, number, PropertyKey::String(key), getter)
            .unwrap()
    );
    let method = Builtin::Instant(InstantMethod::ToString);
    let call = Call { receiver, ..call };
    let CallStep::Call { resume: next, .. } =
        ready(begin(&Local, budget, heap, integers, method, call)).unwrap()
    else {
        panic!("missing digits getter")
    };
    let fuel = budget.used(Resource::Fuel);
    let bytes = budget.used(Resource::MemoryBytes);
    for reply in [value, Err(Value::BigInt(id))] {
        let mismatch = ready(resume(&Local, budget, heap, peer, next, reply));
        assert!(matches!(mismatch, Err(Fault::InvalidState)), "{mismatch:?}");
        assert_eq!(budget.used(Resource::Fuel), fuel);
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
    assert!(matches!(
        ready(resume(&Local, budget, heap, integers, next, value)).unwrap(),
        CallStep::Complete(BuiltinStep::Error(jillclimb_call::ErrorKind::Range))
    ));
}

/// Converting the left instant may run guest code, but cannot replace the right instant.
#[test]
fn compare_inputs() {
    let budget = &mut Budget::new(&Policy::default());
    let heap = &mut ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
    let integers = &mut BigInts::new();
    ready(heap.reserve(&Local, budget, 8, 64)).unwrap();
    let left = Value::Object(heap.intrinsic(Intrinsic::Number).unwrap());
    let earlier = Value::String(
        heap.intern_str(&Local, budget, "2026-01-01T00:00Z")
            .unwrap(),
    );
    let later = Value::String(
        heap.intern_str(&Local, budget, "2026-01-02T00:00Z")
            .unwrap(),
    );
    let builtin = Builtin::Instant(InstantMethod::Compare);
    let call = Call {
        new_target: None,
        receiver: Value::Undefined,
        args: &[left, later],
    };
    let CallStep::Call { resume: next, .. } =
        ready(begin(&Local, budget, heap, integers, builtin, call)).unwrap()
    else {
        panic!("missing instant conversion")
    };
    let result = ready(resume(&Local, budget, heap, integers, next, Ok(earlier))).unwrap();
    assert!(
        matches!(
            result,
            CallStep::Complete(BuiltinStep::Return(Value::Number(-1.0)))
        ),
        "{result:?}"
    );
}

/// The zone and calendar belong to the constructor, even while `ToBigInt` calls guest code.
#[test]
fn zoned_inputs() {
    let budget = &mut Budget::new(&Policy::default());
    let heap = &mut ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
    let integers = &mut BigInts::new();
    ready(heap.reserve(&Local, budget, 8, 64)).unwrap();
    let number = Value::Object(heap.intrinsic(Intrinsic::Number).unwrap());
    let zone = Value::String(heap.intern_str(&Local, budget, "UTC").unwrap());
    let calendar = Value::String(heap.intern_str(&Local, budget, "iso8601").unwrap());
    let builtin = Builtin::ZonedDateTime(ZonedDateTimeMethod::Constructor);
    let call = Call {
        new_target: Some(heap.intrinsic(Intrinsic::ZonedDateTime).unwrap()),
        receiver: Value::Undefined,
        args: &[number, zone, calendar],
    };
    let CallStep::Call { resume: next, .. } =
        ready(begin(&Local, budget, heap, integers, builtin, call)).unwrap()
    else {
        panic!("missing epoch conversion")
    };
    let epoch = ready(integers.intern_i128(&Local, budget, 7)).unwrap();
    let result = ready(resume(
        &Local,
        budget,
        heap,
        integers,
        next,
        Ok(Value::BigInt(epoch)),
    ))
    .unwrap();
    assert!(
        matches!(
            result,
            CallStep::Complete(BuiltinStep::Return(Value::Object(_)))
        ),
        "{result:?}"
    );
}

/// A coerced year still precedes the original invalid month.
#[test]
fn deferred_month() {
    use jillclimb_intrinsic::PlainDateMethod;
    let budget = &mut Budget::new(&Policy::default());
    let heap = &mut ready(jillclimb_bootstrap::initialize(&Local, budget)).unwrap();
    let integers = &mut BigInts::new();
    let builtin = Builtin::PlainDate(PlainDateMethod::Constructor);
    let target = heap.intrinsic(Intrinsic::Number).unwrap();
    let args = [
        Value::Object(target),
        Value::Number(0.0),
        Value::Number(1.0),
    ];
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &args,
    };
    let CallStep::Call { resume: next, .. } =
        ready(begin(&Local, budget, heap, integers, builtin, call)).unwrap()
    else {
        panic!("missing year coercion")
    };
    let result = ready(resume(
        &Local,
        budget,
        heap,
        integers,
        next,
        Ok(Value::Number(2000.0)),
    ))
    .unwrap();
    assert!(
        matches!(
            result,
            CallStep::Complete(BuiltinStep::Error(jillclimb_call::ErrorKind::Range))
        ),
        "{result:?}"
    );
}
