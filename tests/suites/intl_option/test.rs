#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intl_option::{Kind, Options, Resume, Step, convert, resume};
use jillclimb_intrinsic::{Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};

struct Fixture {
    budget: Budget,
    heap: Heap<Local>,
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

    fn convert(&mut self, value: Value, kind: Kind) -> Step {
        ready(convert(
            &Local,
            &mut self.budget,
            &mut self.heap,
            value,
            kind,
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
        Value::BigInt(BigIntId::new(0)),
        symbol,
        string,
    ] {
        assert!(Options::strict(arg).is_none());
        let mut target = Options::coerce(arg).unwrap();
        let before = f.heap.slot_count().unwrap();
        assert_eq!(value(f.read(&mut target, "notPresent", Kind::String)), None);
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
                change: Change::Accessor {
                    get: Some(Some(f.function)),
                    set: None,
                },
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
        let Step::Invoke(CallStep::Call {
            callee,
            receiver,
            args,
            resume: next,
        }) = f.convert(raw, kind)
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
        assert_eq!(
            value(f.resume(next, Ok(Value::Undefined))),
            Some(Value::Undefined)
        );
        let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Iterator).unwrap());
        assert!(matches!(
            f.resume(next, Ok(symbol)),
            Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
        ));
    }
    let integer = Value::BigInt(BigIntId::new(1));
    assert!(matches!(
        f.convert(integer, Kind::Number),
        Step::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
    ));
    let Step::Invoke(CallStep::Call {
        callee, receiver, ..
    }) = f.convert(integer, Kind::String)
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
    let Step::Invoke(CallStep::Call { resume: next, .. }) = f.convert(value, Kind::String) else {
        panic!("missing method")
    };
    let remaining = 5_000_000 - f.budget.used(Resource::Fuel);
    f.budget.charge(&Local, Resource::Fuel, remaining).unwrap();
    let result = ready(resume(&Local, &mut f.budget, &mut f.heap, next, Err(value)));
    assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
}
