#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intl_option::{
    Conversion, Kind, Options, Resume, Step, convert, resume, resume_conversion,
};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};

struct Fixture {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    function: ObjectId,
}

impl Fixture {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        ready(heap.reserve(&Local, &mut budget, 20, 128)).unwrap();
        let function = heap.intrinsic(Intrinsic::Number).unwrap();
        Self {
            budget,
            heap,
            function,
        }
    }

    fn name(&mut self, name: &str) -> PropertyKey {
        PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        )
    }

    fn define(&mut self, object: ObjectId, key: PropertyKey, want: Partial) {
        assert!(
            self.heap
                .define(&Local, &mut self.budget, object, key, want)
                .unwrap()
        );
    }

    fn read(&mut self, options: &mut Options, key: &str, kind: Kind) -> Step {
        let name: Vec<_> = key.encode_utf16().collect();
        ready(options.read(&Local, &mut self.budget, &mut self.heap, &name, kind)).unwrap()
    }

    fn convert(&mut self, value: Value, kind: Kind) -> CallStep<Conversion> {
        ready(convert(
            &Local,
            &mut self.budget,
            &mut self.heap,
            value,
            kind,
        ))
        .unwrap()
    }

    fn resume_conversion(
        &mut self,
        next: Conversion,
        value: Result<Value, Value>,
    ) -> CallStep<Conversion> {
        ready(resume_conversion(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            value,
        ))
        .unwrap()
    }

    fn resume(&mut self, next: Resume, value: Result<Value, Value>) -> Step {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            value,
        ))
        .unwrap()
    }
}

fn value(step: Step) -> Option<Value> {
    let Step::Ready(value) = step else {
        panic!("unexpected guest step: {step:?}")
    };
    value
}

/// The two option schemes differ on primitives. Missing options never
/// inherit fields and data reads leave primitive wrappers unpublished.
#[test]
fn option_receivers() {
    let mut f = Fixture::new(&Policy::default());
    let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    let string = Value::String(f.heap.intern_str(&Local, &mut f.budget, "abc").unwrap());
    for arg in [
        Value::Boolean(false),
        Value::Number(42.0),
        Value::BigInt(BigIntId::ZERO),
        symbol,
        string,
    ] {
        assert!(Options::strict(arg).is_none());
        let mut target = Options::coerce(arg).unwrap();
        let before = f.heap.slot_count().unwrap();
        assert_eq!(value(f.read(&mut target, "notPresent", Kind::String)), None);
        assert_eq!(value(f.read(&mut target, "alsoMissing", Kind::Raw)), None);
        assert_eq!(f.heap.slot_count().unwrap(), before);
    }
    let mut target = Options::coerce(string).unwrap();
    assert_eq!(
        value(f.read(&mut target, "length", Kind::Number)),
        Some(Value::Number(3.0))
    );
    assert!(Options::strict(Value::Null).is_none());
    assert!(Options::coerce(Value::Null).is_none());
    let proto = f.heap.intrinsic(Intrinsic::ObjectPrototype).unwrap();
    let key = f.name("timeZone");
    f.define(proto, key, Partial::value(Value::Number(1.0)));
    for options in [
        Options::coerce(Value::Undefined),
        Options::strict(Value::Undefined),
    ] {
        assert_eq!(
            value(f.read(&mut options.unwrap(), "timeZone", Kind::String)),
            None
        );
    }
}

/// A getter exposes the same boxed receiver used by later options.
/// Missing values and guest throws are distinct completions.
#[test]
fn getter_identity() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Fixture::new(&policy);
        let proto = f.heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
        let key = f.name("localeMatcher");
        f.define(
            proto,
            key,
            Partial {
                change: Change::Getter(Some(f.function)),
                ..Partial::default()
            },
        );
        let mut options = Options::coerce(Value::Number(7.0)).unwrap();
        let Step::Invoke(CallStep::Call {
            callee,
            receiver: Value::Object(wrapper),
            args,
            resume: next,
        }) = f.read(&mut options, "localeMatcher", Kind::String)
        else {
            panic!("missing getter")
        };
        assert_eq!(callee, f.function);
        assert_ne!(wrapper, proto);
        assert!(args.as_ref().is_empty());
        let key = f.name("numeric");
        let result = Value::Boolean(true);
        f.define(wrapper, key, Partial::value(result));
        assert_eq!(value(f.resume(next, Ok(Value::Undefined))), None);
        assert_eq!(
            value(f.read(&mut options, "numeric", Kind::Raw)),
            Some(result)
        );
        assert!(
            matches!(f.resume(next,Err(Value::Object(wrapper))),Step::Invoke(CallStep::Complete(BuiltinStep::Throw(Value::Object(id)))) if id==wrapper)
        );
    }
}

/// Raw options never coerce objects. Delayed conversions preserve the
/// primitive hint and distinguish explicit undefined from an absent option.
#[test]
fn delayed_conversion() {
    let mut f = Fixture::new(&Policy::default());
    let input = f
        .heap
        .create_object(&Local, &mut f.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = PropertyKey::Symbol(f.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    f.define(input, key, Partial::value(Value::Object(f.function)));
    let key = f.name("limit");
    f.define(input, key, Partial::value(Value::Object(input)));
    let mut options = Options::strict(Value::Object(input)).unwrap();
    let raw = value(f.read(&mut options, "limit", Kind::Raw)).unwrap();
    assert_eq!(raw, Value::Object(input));
    for (kind, hint) in [(Kind::Number, "number"), (Kind::String, "string")] {
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume: next,
        } = f.convert(raw, kind)
        else {
            panic!("missing conversion")
        };
        assert_eq!(callee, f.function);
        assert_eq!(receiver, raw);
        let [Value::String(id)] = args.as_ref() else {
            panic!("missing hint")
        };
        assert!(
            f.heap
                .string(*id)
                .unwrap()
                .iter()
                .copied()
                .eq(hint.encode_utf16())
        );
        assert!(matches!(
            f.resume_conversion(next, Ok(Value::Undefined)),
            CallStep::Complete(BuiltinStep::Return(Value::Undefined))
        ));
        let Step::Invoke(CallStep::Call { resume, .. }) = f.read(&mut options, "limit", kind)
        else {
            panic!("missing option conversion")
        };
        assert_eq!(
            value(f.resume(resume, Ok(Value::Undefined))),
            Some(Value::Undefined)
        );
        let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Iterator).unwrap());
        assert!(matches!(
            f.resume_conversion(next, Ok(symbol)),
            CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
        ));
    }
    let integer = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    assert!(matches!(
        f.convert(integer, Kind::Number),
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let CallStep::Call {
        callee, receiver, ..
    } = f.convert(integer, Kind::String)
    else {
        panic!("missing integer formatting")
    };
    assert_eq!(callee, f.heap.intrinsic(Intrinsic::BigIntToString).unwrap());
    assert_eq!(receiver, integer);
}

/// No callback result can restore fuel once the calling budget runs out.
#[test]
fn resume_uses_same_budget() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(5_000_000));
    let mut f = Fixture::new(&policy);
    let value = Value::Object(f.function);
    let CallStep::Call { resume: next, .. } = f.convert(value, Kind::String) else {
        panic!("missing method")
    };
    let remaining = 5_000_000 - f.budget.used(Resource::Fuel);
    f.budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    let result = ready(resume_conversion(
        &Local,
        &mut f.budget,
        &mut f.heap,
        next,
        Err(value),
    ));
    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
}

/// Successive option reads and getter replies must stay with the heap
/// that exposed the primitive wrapper, even when object numbers coincide.
#[test]
fn option_owner() {
    fn getter(f: &mut Fixture, flag: bool) -> (Options, Resume, ObjectId) {
        let proto = f.heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
        let key = f.name("style");
        f.define(
            proto,
            key,
            Partial {
                change: Change::Getter(Some(f.function)),
                ..Partial::default()
            },
        );
        let mut options = Options::coerce(Value::Number(7.0)).unwrap();
        let Step::Invoke(CallStep::Call {
            receiver: Value::Object(wrapper),
            resume,
            ..
        }) = f.read(&mut options, "style", Kind::Raw)
        else {
            panic!("missing getter")
        };
        let key = f.name("numeric");
        f.define(wrapper, key, Partial::value(Value::Boolean(flag)));
        (options, resume, wrapper)
    }

    let mut a = Fixture::new(&Policy::default());
    let mut b = Fixture::new(&Policy::default());
    let (mut options, next, wrapper) = getter(&mut a, true);
    assert_eq!(wrapper, getter(&mut b, false).2);
    let before = b.budget.used(Resource::Fuel);
    let name = b"numeric".map(u16::from);
    let peer = ready(options.read(&Local, &mut b.budget, &mut b.heap, &name, Kind::Raw));
    assert!(matches!(peer, Err(Fault::InvalidState)), "{peer:?}");
    for heap in [&mut a.heap, &mut b.heap] {
        for result in [Ok(Value::Undefined), Err(Value::Object(wrapper))] {
            assert!(matches!(
                ready(resume(&Local, &mut b.budget, heap, next, result)),
                Err(Fault::InvalidState)
            ));
        }
    }
    assert_eq!(b.budget.used(Resource::Fuel), before);
    assert_eq!(value(a.resume(next, Ok(Value::Undefined))), None);
    assert_eq!(
        value(a.read(&mut options, "numeric", Kind::Raw)),
        Some(Value::Boolean(true))
    );
}

/// Foreign budgets never fund conversion or consume a pending reply,
/// including a guest throw and a conversion resumed as an option.
#[test]
fn conversion_owner() {
    let mut a = Fixture::new(&Policy::default());
    let mut b = Fixture::new(&Policy::default());
    let before = b.budget.used(Resource::Fuel);
    let input = Value::Object(a.function);
    for kind in [Kind::Number, Kind::String] {
        assert!(matches!(
            ready(convert(&Local, &mut b.budget, &mut a.heap, input, kind)),
            Err(Fault::InvalidState)
        ));
        let step = a.convert(input, kind);
        let CallStep::Call { resume: next, .. } = step else {
            panic!("missing conversion")
        };
        let Step::Invoke(CallStep::Call { resume: option, .. }) = step.into() else {
            panic!("missing option")
        };
        for heap in [&mut a.heap, &mut b.heap] {
            assert!(matches!(
                ready(resume_conversion(
                    &Local,
                    &mut b.budget,
                    heap,
                    next,
                    Err(input)
                )),
                Err(Fault::InvalidState)
            ));
            assert!(matches!(
                ready(resume(
                    &Local,
                    &mut b.budget,
                    heap,
                    option,
                    Ok(Value::Undefined)
                )),
                Err(Fault::InvalidState)
            ));
        }
        assert_eq!(
            value(a.resume(option, Ok(Value::Undefined))),
            Some(Value::Undefined)
        );
    }
    assert_eq!(b.budget.used(Resource::Fuel), before);
}

/// A primitive string retains its heap even when no wrapper is exposed.
#[test]
fn virtual_string_property_stays_on_the_original_heap() {
    let mut a = Fixture::new(&Policy::default());
    let mut b = Fixture::new(&Policy::default());
    let id = a.heap.intern_str(&Local, &mut a.budget, "abcde").unwrap();
    assert_eq!(
        b.heap.intern_str(&Local, &mut b.budget, "abcdef").unwrap(),
        id
    );
    let mut target = Options::coerce(Value::String(id)).unwrap();
    let before = a.heap.slot_count().unwrap();
    let length = Some(Value::Number(5.0));
    assert_eq!(value(a.read(&mut target, "length", Kind::Number)), length);
    let key: Vec<_> = "length".encode_utf16().collect();
    let fuel = b.budget.used(Resource::Fuel);
    let step = ready(target.read(&Local, &mut b.budget, &mut b.heap, &key, Kind::Number));
    assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
    assert_eq!(b.budget.used(Resource::Fuel), fuel);
    assert_eq!(value(a.read(&mut target, "length", Kind::Number)), length);
    assert_eq!(a.heap.slot_count().unwrap(), before);
}
