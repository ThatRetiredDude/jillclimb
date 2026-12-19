//! Replay guest callback completions without consuming a native stack frame.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_date_builtin::Resume;
use jillclimb_heap::{ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{DateMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    hook: ObjectId,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let hook = heap.intrinsic(Intrinsic::Date).unwrap();
        Self { heap, budget, hook }
    }

    fn object(&mut self, kind: ObjectKind) -> ObjectId {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        self.heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap()
    }

    fn string(&mut self, text: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn define(&mut self, object: ObjectId, key: PropertyKey, descriptor: Descriptor) {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        assert!(
            self.heap
                .define(&Local, &mut self.budget, object, key, descriptor.into())
                .unwrap()
        );
    }

    fn argument(&mut self) -> ObjectId {
        let object = self.object(ObjectKind::Ordinary);
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        self.define(object, key, Descriptor::data(Value::Object(self.hook)));
        object
    }

    fn getter(&mut self, object: ObjectId, name: &str, callee: ObjectId) {
        let Value::String(key) = self.string(name) else {
            panic!();
        };
        self.define(
            object,
            PropertyKey::String(key),
            Descriptor {
                configurable: true,
                enumerable: true,
                kind: Kind::Accessor {
                    get: Some(callee),
                    set: None,
                },
            },
        );
    }

    fn begin(&mut self, method: DateMethod, call: Call<'_>) -> CallStep<Resume> {
        ready(jillclimb_date_builtin::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
        .unwrap()
    }

    fn resume(&mut self, next: Resume, value: Value) -> CallStep<Resume> {
        ready(jillclimb_date_builtin::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            next,
            Ok(value),
        ))
        .unwrap()
    }

    fn conversion(&mut self, step: CallStep<Resume>, object: ObjectId, hint: &str) -> Resume {
        nested(step, self.hook, object, &[self.string(hint)])
    }

    fn intercepted(
        &mut self,
        step: CallStep<Resume>,
        target: ObjectId,
        name: &str,
        receiver: ObjectId,
    ) -> Resume {
        let CallStep::Call {
            callee,
            args,
            resume,
            ..
        } = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.heap.intrinsic(Intrinsic::ReflectGet).unwrap());
        assert_eq!(
            args.as_ref(),
            &[
                Value::Object(target),
                self.string(name),
                Value::Object(receiver)
            ]
        );
        resume
    }
}

fn nested(
    step: CallStep<Resume>,
    target: ObjectId,
    object: ObjectId,
    expected: &[Value],
) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("expected callback, got {step:?}");
    };
    assert_eq!(callee, target);
    assert_eq!(receiver, Value::Object(object));
    assert_eq!(args.as_ref(), expected);
    resume
}

fn outcome(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(outcome) = step else {
        panic!("expected completion, got {step:?}");
    };
    outcome
}

fn method(object: ObjectId, args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Object(object),
        new_target: None,
        args,
    }
}

/// Capture receiver defaults before coercion. An invalid starting date still
/// converts every supplied component, without clobbering a reentrant update.
#[test]
fn original_fields() {
    let mut js = Realm::new();
    let arg = js.argument();
    let args = [Value::Object(arg); 2];
    for original in [3_723_456.0, f64::NAN] {
        let date = js.object(date_kind(original));
        let call = method(date, &args);
        let step = js.begin(DateMethod::SetUtcHours, call);
        let next = js.conversion(step, arg, "number");
        let change = method(date, &[Value::Number(86_400_100.0)]);
        assert_eq!(
            outcome(js.begin(DateMethod::SetTime, change)),
            BuiltinStep::Return(Value::Number(86_400_100.0))
        );
        let step = js.resume(next, Value::Number(5.0));
        let next = js.conversion(step, arg, "number");
        let result = outcome(js.resume(next, Value::Number(18.0)));
        if original.is_nan() {
            assert!(matches!(result,BuiltinStep::Return(Value::Number(n)) if n.is_nan()));
            assert_eq!(js.heap.kind(date).unwrap(), date_kind(86_400_100.0));
        } else {
            assert_eq!(result, BuiltinStep::Return(Value::Number(19_083_456.0)));
            assert_eq!(js.heap.kind(date).unwrap(), date_kind(19_083_456.0));
        }
    }
}

/// A suspended setter retains the supplied minutes. An omitted field
/// keeps its value, while explicit undefined makes the date invalid.
#[test]
fn saved_minutes() {
    let mut js = Realm::new();
    let arg = js.argument();
    let date = js.object(date_kind(0.0));
    let args = [Value::Object(arg), Value::Number(18.0)];
    let call = method(date, &args);
    let step = js.begin(DateMethod::SetUtcHours, call);
    let next = js.conversion(step, arg, "number");
    let step = js.resume(next, Value::Number(5.0));
    assert_eq!(
        outcome(step),
        BuiltinStep::Return(Value::Number(19_080_000.0))
    );
    let step = js.begin(DateMethod::SetUtcHours, method(date, &args[..1]));
    let next = js.conversion(step, arg, "number");
    assert_eq!(
        outcome(js.resume(next, Value::Number(6.0))),
        BuiltinStep::Return(Value::Number(22_680_000.0))
    );
    let invalid = [Value::Object(arg), Value::Undefined];
    let step = js.begin(DateMethod::SetUtcHours, method(date, &invalid));
    let next = js.conversion(step, arg, "number");
    assert!(matches!(outcome(js.resume(next, Value::Number(7.0))),
                     BuiltinStep::Return(Value::Number(n)) if n.is_nan()));
}

/// Static operations also keep their unconverted arguments on one
/// heap. Equal object indices on a peer cannot consume fuel or resume.
#[test]
fn utc_keeps_its_heap() {
    let mut js = Realm::new();
    let mut peer = Realm::new();
    let arg = js.argument();
    assert_eq!(peer.argument(), arg);
    let args = [Value::Object(arg); 2];
    let step = js.begin(DateMethod::Utc, method(js.hook, &args));
    let next = js.conversion(step, arg, "number");
    let spent = peer.budget.used(Resource::Fuel);
    let year = Value::Number(1970.0);
    assert!(matches!(
        ready(jillclimb_date_builtin::resume(
            &Local,
            &mut peer.budget,
            &mut peer.heap,
            next,
            Ok(year),
        )),
        Err(Fault::InvalidState)
    ));
    assert_eq!(peer.budget.used(Resource::Fuel), spent);
    let step = js.resume(next, year);
    let next = js.conversion(step, arg, "number");
    assert_eq!(
        outcome(js.resume(next, Value::Number(0.0))),
        BuiltinStep::Return(Value::Number(0.0))
    );
}

/// Seven calls contribute fields in order. Excess arguments stay unread.
#[test]
fn utc_components() {
    let mut js = Realm::new();
    let object = js.argument();
    let args = [Value::Object(object); 8];
    let call = method(js.hook, &args);
    let mut step = js.begin(DateMethod::Utc, call);
    for n in [1970.0, 0.0, 2.0, 1.0, 2.0, 3.0, 4.0] {
        let next = js.conversion(step, object, "number");
        step = js.resume(next, Value::Number(n));
    }
    assert_eq!(
        outcome(step),
        BuiltinStep::Return(Value::Number(90_123_004.0))
    );
}

/// Constructor argument coercion uses the default hint and precedes
/// new-target prototype lookup. Static parsing requests the string hint.
#[test]
fn argument_then_prototype() {
    let mut js = Realm::new();
    let object = js.argument();
    let target = js.object(ObjectKind::Ordinary);
    let custom = js.object(ObjectKind::Ordinary);
    let args = [Value::Object(object)];
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &args,
    };
    let step = js.begin(DateMethod::Constructor, call);
    let next = js.conversion(step, object, "default");
    js.getter(target, "prototype", js.hook);
    let instant = js.string("1970-01-01T00:00:00.007Z");
    let next = nested(js.resume(next, instant), js.hook, target, &[]);
    let result = outcome(js.resume(next, Value::Object(custom)));
    let BuiltinStep::Return(Value::Object(date)) = result else {
        panic!();
    };
    assert_eq!(js.heap.kind(date).unwrap(), date_kind(7.0));
    assert_eq!(js.heap.prototype(date).unwrap(), Some(custom));
    let call = method(object, &args);
    let step = js.begin(DateMethod::Parse, call);
    let next = js.conversion(step, object, "string");
    assert_eq!(
        outcome(js.resume(next, instant)),
        BuiltinStep::Return(Value::Number(7.0))
    );
}

/// Generic `toJSON` converts before looking up `toISOString`. Nonfinite
/// numbers skip both getter and invocation. Any return type is permitted.
#[test]
fn json_protocol() {
    let mut js = Realm::new();
    let object = js.argument();
    let call = method(object, &[]);
    let step = js.begin(DateMethod::ToJson, call);
    let next = js.conversion(step, object, "number");
    assert_eq!(
        outcome(js.resume(next, Value::Number(f64::NEG_INFINITY))),
        BuiltinStep::Return(Value::Null)
    );
    let step = js.begin(DateMethod::ToJson, call);
    let next = js.conversion(step, object, "number");
    let getter = js.heap.intrinsic(Intrinsic::Boolean).unwrap();
    js.getter(object, "toISOString", getter);
    let step = js.resume(next, Value::Null);
    let next = nested(step, getter, object, &[]);
    let step = js.resume(next, Value::Object(js.hook));
    let next = nested(step, js.hook, object, &[]);
    assert_eq!(
        outcome(js.resume(next, Value::Object(object))),
        BuiltinStep::Return(Value::Object(object))
    );
}

/// Date's generic default hint means string-first. A failed first method
/// discovers a second method installed only after the guest callback.
#[test]
fn ordinary_fallback() {
    let mut js = Realm::new();
    let object = js.argument();
    let getter = js.heap.intrinsic(Intrinsic::Boolean).unwrap();
    js.getter(object, "toString", getter);
    let args = [js.string("default")];
    let call = method(object, &args);
    let next = nested(js.begin(DateMethod::ToPrimitive, call), getter, object, &[]);
    let next = nested(
        js.resume(next, Value::Object(js.hook)),
        js.hook,
        object,
        &[],
    );
    js.getter(object, "valueOf", getter);
    let next = nested(js.resume(next, Value::Object(object)), getter, object, &[]);
    assert_eq!(
        outcome(js.resume(next, Value::Null)),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// A guest throw preserves its identity. Fuel failure during resumption
/// stays outside guest handling and cannot publish a setter update.
#[test]
fn abrupt_completion() {
    let mut js = Realm::new();
    let arg = js.argument();
    let args = [Value::Object(arg)];
    let old = date_kind(123.0);
    let date = js.object(old);
    let call = method(date, &args);
    let step = js.begin(DateMethod::SetTime, call);
    let next = js.conversion(step, arg, "number");
    let thrown = Value::Object(arg);
    let step = ready(jillclimb_date_builtin::resume(
        &Local,
        &mut js.budget,
        &mut js.heap,
        next,
        Err(thrown),
    ))
    .unwrap();
    assert_eq!(outcome(step), BuiltinStep::Throw(thrown));
    let step = js.begin(DateMethod::SetTime, call);
    let next = js.conversion(step, arg, "number");
    let Limit::Finite(limit) = js.budget.policy().limit(Resource::Fuel) else {
        panic!()
    };
    let charge = limit - js.budget.used(Resource::Fuel);
    js.budget.charge(&Local, Resource::Fuel, charge).unwrap();
    assert!(matches!(
        ready(jillclimb_date_builtin::resume(
            &Local,
            &mut js.budget,
            &mut js.heap,
            next,
            Ok(Value::Null)
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert_eq!(js.heap.kind(date).unwrap(), old);
}

/// Subsequent guest calls reuse the native stack. Seven component callbacks
/// and nested prototype selection must fit on a bounded worker stack.
#[test]
fn bounded_callbacks() {
    assert!(size_of::<Resume>() <= 160);
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            utc_components();
            argument_then_prototype();
            json_protocol();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Both the intercepted method lookup and the method itself receive
/// the coerced object even when the proxy is an ancestor.
#[test]
fn inherited_iso_method() {
    let mut js = Realm::new();
    let object = js.argument();
    let handler = js.object(ObjectKind::Ordinary);
    let proxy = js.object(ObjectKind::Proxy {
        kind: ProxyKind::Object,
        slots: Some(ProxySlots {
            target: handler,
            handler,
        }),
    });
    let call = method(object, &[]);
    let step = js.begin(DateMethod::ToJson, call);
    let next = js.conversion(step, object, "number");
    assert!(
        js.heap
            .set_prototype(&Local, &mut js.budget, object, Some(proxy))
            .unwrap()
    );
    let step = js.resume(next, Value::Number(0.0));
    let next = js.intercepted(step, proxy, "toISOString", object);
    let step = js.resume(next, Value::Object(js.hook));
    let next = nested(step, js.hook, object, &[]);
    let output = js.string("custom");
    assert_eq!(
        outcome(js.resume(next, output)),
        BuiltinStep::Return(output)
    );
}

/// Revocation during the prototype read matters only for a non-object
/// result, which requires consulting the constructor's realm.
#[test]
fn prototype_after_revocation() {
    let mut js = Realm::new();
    let handler = js.object(ObjectKind::Ordinary);
    for value in [Value::Null, Value::Object(handler)] {
        let kind = ProxyKind::Constructor;
        ready(js.heap.reserve(&Local, &mut js.budget, 2, 0)).unwrap();
        let (proxy, revoker) = js
            .heap
            .create_revocable_proxy(
                &Local,
                &mut js.budget,
                kind,
                ProxySlots {
                    target: js.hook,
                    handler,
                },
                None,
            )
            .unwrap();
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(proxy),
            args: &[Value::Number(27.0)],
        };
        let step = js.begin(DateMethod::Constructor, call);
        let next = js.intercepted(step, proxy, "prototype", proxy);
        js.heap
            .revoke_proxy(&Local, &mut js.budget, revoker)
            .unwrap();
        let result = outcome(js.resume(next, value));
        if let Value::Object(p) = value {
            let BuiltinStep::Return(Value::Object(date)) = result else {
                panic!("{result:?}")
            };
            assert_eq!(js.heap.kind(date).unwrap(), date_kind(27.0));
            assert_eq!(js.heap.prototype(date).unwrap(), Some(p));
        } else {
            assert_eq!(result, BuiltinStep::Error(ErrorKind::Type));
        }
    }
}

fn date_kind(number: f64) -> ObjectKind {
    ObjectKind::Date(jillclimb_date::DateValue::from_bits(number.to_bits()).unwrap())
}

/// Each setter coerces just its own fields, including on an invalid Date.
/// Only the time and year setters can revive an invalid Date.
#[test]
fn setter_sequences() {
    const MAX_SUPPLIED: usize = 5;
    let mut js = Realm::new();
    let arg = js.argument();
    let args = [Value::Object(arg); MAX_SUPPLIED];
    for (setter, count, revives) in [
        (DateMethod::SetTime, 1, true),
        (DateMethod::SetYear, 1, true),
        (DateMethod::SetUtcFullYear, 3, true),
        (DateMethod::SetUtcMonth, 2, false),
        (DateMethod::SetUtcDate, 1, false),
        (DateMethod::SetUtcHours, 4, false),
        (DateMethod::SetUtcMinutes, 3, false),
        (DateMethod::SetUtcSeconds, 2, false),
        (DateMethod::SetUtcMilliseconds, 1, false),
    ] {
        for supplied in 1..=MAX_SUPPLIED {
            let date = js.object(date_kind(f64::NAN));
            let call = method(date, &args[..supplied]);
            let mut step = js.begin(setter, call);
            for _ in 0..supplied.min(count) {
                let next = js.conversion(step, arg, "number");
                step = js.resume(next, Value::Number(1.0));
            }
            let BuiltinStep::Return(Value::Number(number)) = outcome(step) else {
                panic!("missing setter result");
            };
            assert_eq!(number.is_finite(), revives);
            let ObjectKind::Date(value) = js.heap.kind(date).unwrap() else {
                panic!("missing date slot");
            };
            assert_eq!(value.time().is_some(), revives);
        }
    }
}

/// A setter resumed on a different heap cannot write its same-index Date.
#[test]
fn setter_keeps_its_receiver() {
    let mut js = Realm::new();
    let mut other = Realm::new();
    let original = date_kind(123.0);
    let date = js.object(original);
    assert_eq!(other.object(original), date);
    let arg = js.argument();
    assert_eq!(other.argument(), arg);
    let args = [Value::Object(arg)];
    let call = method(date, &args);
    let step = js.begin(DateMethod::SetTime, call);
    let next = js.conversion(step, arg, "number");
    let value = Value::Number(5.0);
    let spent = other.budget.used(Resource::Fuel);
    let redirected = ready(jillclimb_date_builtin::resume(
        &Local,
        &mut other.budget,
        &mut other.heap,
        next,
        Ok(value),
    ));
    assert_eq!(other.heap.kind(date).unwrap(), original);
    assert!(matches!(redirected, Err(Fault::InvalidState)));
    // Even on the issuing heap, a peer payer cannot consume fuel or write.
    assert!(matches!(
        ready(jillclimb_date_builtin::begin(
            &Local,
            &mut other.budget,
            &mut js.heap,
            DateMethod::SetTime,
            call,
        )),
        Err(Fault::InvalidState)
    ));
    assert!(matches!(
        ready(jillclimb_date_builtin::resume(
            &Local,
            &mut other.budget,
            &mut js.heap,
            next,
            Ok(value),
        )),
        Err(Fault::InvalidState)
    ));
    let (receiver, _) = js.heap.date_receiver(date).unwrap().unwrap();
    assert!(matches!(
        js.heap.date_write(&Local, &mut other.budget, receiver),
        Err(Fault::InvalidState)
    ));
    assert_eq!(js.heap.kind(date).unwrap(), original);
    assert_eq!(other.budget.used(Resource::Fuel), spent);
    assert_eq!(outcome(js.resume(next, value)), BuiltinStep::Return(value));
    assert_eq!(js.heap.kind(date).unwrap(), date_kind(5.0));
}

/// Captured Dates cannot be rebranded or issued before a batch commits.
#[test]
fn date_requires_a_published_slot() {
    let mut js = Realm::new();
    let kind = date_kind(123.0);
    let ordinary = js.object(ObjectKind::Ordinary);
    ready(js.heap.reserve(&Local, &mut js.budget, 1, 0)).unwrap();
    let date = {
        let mut batch = js.heap.batch();
        let date = batch
            .create_object(&Local, &mut js.budget, kind, None)
            .unwrap();
        assert!(matches!(
            batch.date_receiver(date),
            Err(Fault::InvalidState)
        ));
        batch.commit();
        date
    };
    assert!(matches!(js.heap.date_receiver(date), Ok(Some(_))));
    for (id, proposed) in [(date, ObjectKind::Ordinary), (ordinary, kind), (date, kind)] {
        assert!(matches!(
            js.heap.replace_kind(&Local, &mut js.budget, id, proposed),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(js.heap.kind(date).unwrap(), kind);
    assert_eq!(js.heap.kind(ordinary).unwrap(), ObjectKind::Ordinary);
}

/// A locale getter cannot install a captured instant in another live heap.
#[test]
fn locale_length_replies_keep_the_captured_date_on_its_heap() {
    const DAY: f64 = 86_400_000.0;
    let mut js = Realm::new();
    let mut peer = Realm::new();
    let date = js.object(date_kind(0.0));
    assert_eq!(date, peer.object(date_kind(DAY)));
    let list = js.object(ObjectKind::Ordinary);
    assert_eq!(list, peer.object(ObjectKind::Ordinary));
    for realm in [&mut js, &mut peer] {
        realm.getter(list, "length", realm.hook);
    }
    let args = [Value::Object(list)];
    let call = method(date, &args);
    let start = |realm: &mut Realm| {
        let step = realm.begin(DateMethod::ToLocaleDateString, call);
        nested(step, realm.hook, list, &[])
    };
    let mine = start(&mut js);
    let theirs = start(&mut peer);
    let empty = Value::Number(0.0);
    for (realm, next) in [(&mut peer, mine), (&mut js, theirs)] {
        let fuel = realm.budget.used(Resource::Fuel);
        let redirected = ready(jillclimb_date_builtin::resume(
            &Local,
            &mut realm.budget,
            &mut realm.heap,
            next,
            Ok(empty),
        ));
        assert!(matches!(redirected, Err(Fault::InvalidState)));
        assert_eq!(realm.budget.used(Resource::Fuel), fuel);
    }
    let finish = |realm: &mut Realm, next| {
        let BuiltinStep::Return(Value::String(id)) = outcome(realm.resume(next, empty)) else {
            panic!("expected date string");
        };
        realm.heap.string(id).unwrap().to_vec()
    };
    assert_ne!(finish(&mut js, mine), finish(&mut peer, theirs));
}
