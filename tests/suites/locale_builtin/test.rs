#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, LocaleMethod, ObjectMethod, WellKnownSymbol};
use jillclimb_locale_builtin::{Resume, begin, resume};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Fixture {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    constructor: ObjectId,
}

impl Fixture {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let constructor = heap.intrinsic(Intrinsic::Locale).unwrap();
        ready(heap.reserve(&Local, &mut budget, 128, 2048)).unwrap();
        Self {
            heap,
            budget,
            constructor,
        }
    }

    fn text(&mut self, text: &str) -> Value {
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn object(&mut self, prototype: Option<ObjectId>) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, prototype)
            .unwrap()
    }

    fn function(&mut self) -> ObjectId {
        let kind = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));
        self.heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap()
    }

    fn define(&mut self, object: ObjectId, name: &str, mut descriptor: Partial) {
        let key = PropertyKey::String(
            self.heap
                .intern_str(&Local, &mut self.budget, name)
                .unwrap(),
        );
        descriptor.configurable = Some(true);
        assert!(
            self.heap
                .define(&Local, &mut self.budget, object, key, descriptor)
                .unwrap()
        );
    }

    fn getter(&mut self, object: ObjectId, name: &str) -> ObjectId {
        let id = self.function();
        self.define(
            object,
            name,
            Partial {
                change: Change::Getter(Some(id)),
                ..Partial::default()
            },
        );
        id
    }

    fn hook(&mut self, object: ObjectId) -> ObjectId {
        let id = self.function();
        let key = PropertyKey::Symbol(self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    key,
                    Partial::value(Value::Object(id))
                )
                .unwrap()
        );
        id
    }

    fn make(&mut self, tag: Value, options: Value) -> CallStep<Resume> {
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(self.constructor),
            args: &[tag, options],
        };
        ready(begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            LocaleMethod::Constructor,
            call,
        ))
        .unwrap()
    }

    fn method(&mut self, object: ObjectId, method: LocaleMethod) -> BuiltinStep {
        let call = Call {
            receiver: Value::Object(object),
            new_target: None,
            args: &[],
        };
        done(
            ready(begin(
                &Local,
                &mut self.budget,
                &mut self.heap,
                method,
                call,
            ))
            .unwrap(),
        )
    }

    fn resume(&mut self, state: Resume, result: Result<Value, Value>) -> CallStep<Resume> {
        ready(resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            result,
        ))
        .unwrap()
    }

    fn assert_text(&mut self, object: ObjectId, method: LocaleMethod, expected: &str) {
        let result = self.method(object, method);
        let BuiltinStep::Return(Value::String(id)) = result else {
            panic!("{method:?} returned {result:?}")
        };
        assert_eq!(
            String::from_utf16(self.heap.string(id).unwrap()).unwrap(),
            expected
        );
    }
}

fn object(result: BuiltinStep) -> ObjectId {
    let BuiltinStep::Return(Value::Object(id)) = result else {
        panic!("expected a Locale, got {result:?}")
    };
    id
}

fn done(step: CallStep<Resume>) -> BuiltinStep {
    let CallStep::Complete(result) = step else {
        panic!("expected completion, got {step:?}")
    };
    result
}

fn waiting(
    step: CallStep<Resume>,
    function: ObjectId,
    input: ObjectId,
    arguments: &[Value],
) -> Resume {
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = step
    else {
        panic!("expected callback, got {step:?}")
    };
    assert_eq!(callee, function);
    assert_eq!(receiver, Value::Object(input));
    assert_eq!(args.as_ref(), arguments);
    resume
}

/// All eleven getters see the original receiver in constructor order.
/// Numeric uses truthiness, even when the object has a conversion hook.
#[test]
fn inherited_options() {
    let mut f = Fixture::new(&Policy::default());
    let proto = f.object(None);
    let options = f.object(Some(proto));
    f.hook(options);
    let tag = f.text("sh-UK-1990-u-kn-false-x-tag");
    let mut callbacks = Vec::new();
    for (name, value) in [
        ("language", f.text("de")),
        ("script", f.text("Cyrl")),
        ("region", f.text("UK")),
        ("variants", f.text("BISKEn-1901")),
        ("calendar", f.text("islamicc")),
        ("collation", f.text("phonebk")),
        ("firstDayOfWeek", Value::Number(7.0)),
        ("hourCycle", f.text("h23")),
        ("caseFirst", f.text("lower")),
        ("numeric", Value::Object(options)),
        ("numberingSystem", f.text("thai")),
    ] {
        callbacks.push((f.getter(proto, name), value));
    }
    let mut step = f.make(tag, Value::Object(options));
    for (getter, value) in callbacks {
        step = f.resume(waiting(step, getter, options, &[]), Ok(value));
    }
    let id = object(done(step));
    for (method, expected) in [
        (
            LocaleMethod::ToString,
            "de-Cyrl-GB-1901-bisken-u-ca-islamic-civil-co-phonebk-fw-sun-hc-h23-kf-lower-kn-nu-thai-x-tag",
        ),
        (LocaleMethod::BaseName, "de-Cyrl-GB-1901-bisken"),
        (LocaleMethod::Language, "de"),
        (LocaleMethod::Script, "Cyrl"),
        (LocaleMethod::Region, "GB"),
        (LocaleMethod::Variants, "1901-bisken"),
        (LocaleMethod::Calendar, "islamic-civil"),
        (LocaleMethod::Collation, "phonebk"),
        (LocaleMethod::FirstDayOfWeek, "sun"),
        (LocaleMethod::HourCycle, "h23"),
        (LocaleMethod::CaseFirst, "lower"),
        (LocaleMethod::NumberingSystem, "thai"),
    ] {
        f.assert_text(id, method, expected);
    }
    assert_eq!(
        f.method(id, LocaleMethod::Numeric),
        BuiltinStep::Return(Value::Boolean(true))
    );
}

/// Prototype selection precedes tag conversion. Cloning a branded object
/// skips user methods, and likely-subtag operations use the original constructor.
#[test]
fn constructor_and_likely_prototype() {
    let mut f = Fixture::new(&Policy::default());
    let target = f.function();
    let prototype = f.object(None);
    let getter = f.getter(target, "prototype");
    let input = f.object(None);
    let hook = f.hook(input);
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &[Value::Object(input)],
    };
    let step = ready(begin(
        &Local,
        &mut f.budget,
        &mut f.heap,
        LocaleMethod::Constructor,
        call,
    ))
    .unwrap();
    let state = waiting(step, getter, target, &[]);
    let step = f.resume(state, Ok(Value::Object(prototype)));
    let hint = f.text("string");
    let state = waiting(step, hook, input, &[hint]);
    let tag = f.text("zh-TW-u-ca-chinese");
    let id = object(done(f.resume(state, Ok(tag))));
    assert_eq!(f.heap.prototype(id).unwrap(), Some(prototype));
    f.hook(id);
    f.getter(id, "toString");
    let cloned = object(done(f.make(Value::Object(id), Value::Undefined)));
    let maximal = object(f.method(id, LocaleMethod::Maximize));
    let minimal = object(f.method(maximal, LocaleMethod::Minimize));
    let standard = f.heap.intrinsic(Intrinsic::LocalePrototype).unwrap();
    for fresh in [cloned, maximal, minimal] {
        assert_ne!(id, fresh);
        assert_eq!(f.heap.prototype(fresh).unwrap(), Some(standard));
    }
    f.assert_text(cloned, LocaleMethod::ToString, "zh-TW-u-ca-chinese");
    f.assert_text(maximal, LocaleMethod::ToString, "zh-Hant-TW-u-ca-chinese");
    f.assert_text(minimal, LocaleMethod::ToString, "zh-TW-u-ca-chinese");
}

/// Invalid receivers fail the brand check. Missing, empty and false
/// keyword values remain distinct.
#[test]
fn brands_and_empty_keys() {
    let mut f = Fixture::new(&Policy::default());
    let proto = f.heap.intrinsic(Intrinsic::LocalePrototype).unwrap();
    for method in [
        LocaleMethod::Constructor,
        LocaleMethod::Language,
        LocaleMethod::ToString,
        LocaleMethod::Maximize,
        LocaleMethod::GetWeekInfo,
    ] {
        assert_eq!(f.method(proto, method), BuiltinStep::Error(ErrorKind::Type));
    }
    let tag = f.text("und-u-ca-kn-false");
    let id = object(done(f.make(tag, Value::Undefined)));
    f.assert_text(id, LocaleMethod::Language, "und");
    f.assert_text(id, LocaleMethod::Calendar, "");
    for method in [
        LocaleMethod::Script,
        LocaleMethod::Region,
        LocaleMethod::Variants,
        LocaleMethod::HourCycle,
    ] {
        assert_eq!(f.method(id, method), BuiltinStep::Return(Value::Undefined));
    }
    assert_eq!(
        f.method(id, LocaleMethod::Numeric),
        BuiltinStep::Return(Value::Boolean(false))
    );
}

/// Invalid options stop before the next getter. A conversion returning
/// undefined is different from a missing property, and throws keep identity.
#[test]
fn error_order_and_coercion() {
    let mut f = Fixture::new(&Policy::default());
    let options = f.object(None);
    let getter = f.getter(options, "variants");
    let next = f.getter(options, "calendar");
    let tag = f.text("en");
    let bad = f.text("en-");
    let range = BuiltinStep::Error(ErrorKind::Range);
    let type_error = BuiltinStep::Error(ErrorKind::Type);
    assert_eq!(done(f.make(bad, Value::Null)), type_error);
    assert_eq!(done(f.make(bad, Value::Object(options))), range);
    assert_eq!(
        done(f.make(Value::Number(1.0), Value::Object(options))),
        type_error
    );
    let step = f.make(tag, Value::Object(options));
    let state = waiting(step, getter, options, &[]);
    let missing = f.resume(state, Ok(Value::Undefined));
    let missing = waiting(missing, next, options, &[]);
    let id = object(done(f.resume(missing, Ok(Value::Undefined))));
    f.assert_text(id, LocaleMethod::ToString, "en");
    for invalid in [f.text(""), f.text("ABCde-abcde")] {
        assert_eq!(done(f.resume(state, Ok(invalid))), range);
    }
    let symbol = Value::Symbol(f.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    assert_eq!(done(f.resume(state, Ok(symbol))), type_error);
    let input = f.object(None);
    let hook = f.hook(input);
    let hint = f.text("string");
    let state = waiting(
        f.resume(state, Ok(Value::Object(input))),
        hook,
        input,
        &[hint],
    );
    assert_eq!(done(f.resume(state, Ok(Value::Undefined))), range);
    assert_eq!(
        done(f.resume(state, Err(Value::Object(options)))),
        BuiltinStep::Throw(Value::Object(options))
    );
}

/// Accepted primitive spellings survive callbacks exactly. Enumerated
/// values are case-sensitive and checked before canonicalization.
#[test]
fn primitive_boundaries() {
    let mut f = Fixture::new(&Policy::default());
    let options = f.object(None);
    let tag = f.text("en");
    for (name, value) in [
        ("variants", Value::Number(99_999_999.0)),
        ("collation", Value::Number(f64::INFINITY)),
        ("firstDayOfWeek", Value::Number(-0.0)),
        ("numberingSystem", Value::Number(f64::NAN)),
        ("caseFirst", Value::Boolean(false)),
        ("calendar", Value::Null),
        ("numeric", Value::Number(f64::NAN)),
    ] {
        f.define(options, name, Partial::value(value));
    }
    let id = object(done(f.make(tag, Value::Object(options))));
    f.assert_text(
        id,
        LocaleMethod::ToString,
        "en-99999999-u-ca-null-co-infinity-fw-sun-kf-false-kn-false-nu-nan",
    );
    for (name, value) in [
        ("hourCycle", f.text("H12")),
        ("caseFirst", f.text("Lower")),
        ("variants", Value::Number(100_000_000.0)),
        ("firstDayOfWeek", Value::Number(8.0)),
        ("collation", Value::Number(-12.0)),
    ] {
        let input = f.object(None);
        f.define(input, name, Partial::value(value));
        assert_eq!(
            done(f.make(tag, Value::Object(input))),
            BuiltinStep::Error(ErrorKind::Range)
        );
    }
}

fn paused(policy: &Policy) -> (Fixture, Resume) {
    let mut f = Fixture::new(policy);
    let tag = f.text("iw-UK-u-kn");
    let options = f.object(None);
    let getter = f.getter(options, "numeric");
    let step = f.make(tag, Value::Object(options));
    let state = waiting(step, getter, options, &[]);
    (f, state)
}

/// A getter suspension cannot replenish the realm budget. At one unit
/// short, neither the Locale nor its newly canonicalized string is published.
#[test]
fn resumed_fuel() {
    assert!(size_of::<Resume>() <= 160);
    for policy in [Policy::default(), Policy::permissive()] {
        let (mut f, state) = paused(&policy);
        let answer = Value::Boolean(false);
        let id = object(done(f.resume(state, Ok(answer))));
        let needed = f.budget.used(Resource::Fuel);
        f.assert_text(id, LocaleMethod::ToString, "he-GB-u-kn-false");
        for n in [needed, needed - 1] {
            let mut limited = policy.clone();
            limited.set(Resource::Fuel, Limit::Finite(n));
            let (mut f, state) = paused(&limited);
            let before = f.heap.slot_count().unwrap();
            let result = ready(resume(
                &Local,
                &mut f.budget,
                &mut f.heap,
                state,
                Ok(answer),
            ));
            if n == needed {
                object(done(result.unwrap()));
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                assert_eq!(f.heap.slot_count().unwrap(), before);
            }
        }
    }
}

/// Exercise constructor suspension and likely-subtag lookup on a bounded
/// native stack in the debug build as well as optimized builds.
#[test]
fn small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            constructor_and_likely_prototype();
            inherited_options();
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A primitive options object is unobservable if there are no getters.
/// Terminal failure during construction must not publish its wrapper.
#[test]
fn exhausted_primitive() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Fixture::new(&policy);
        let tag = f.text("hy-SU");
        let options = Value::Boolean(true);
        object(done(f.make(tag, options)));
        let mut nofinish = policy.clone();
        nofinish.set(
            Resource::Fuel,
            Limit::Finite(f.budget.used(Resource::Fuel) - 1),
        );
        let mut probe = Fixture::new(&nofinish);
        let tag = probe.text("hy-SU");
        let args = [tag, options];
        let before = probe.heap.slot_count().unwrap();
        let result = ready(begin(
            &Local,
            &mut probe.budget,
            &mut probe.heap,
            LocaleMethod::Constructor,
            Call {
                receiver: Value::Undefined,
                new_target: Some(probe.constructor),
                args: &args,
            },
        ));
        assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
        assert_eq!(before, probe.heap.slot_count().unwrap());
    }
}

/// An invalid inherited data option must leave no published wrapper
/// when no getter, coercion hook or callback has received that object.
#[test]
fn invalid_primitive() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut f = Fixture::new(&policy);
        let tag = f.text("de");
        let prototype = f.heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
        f.define(prototype, "hourCycle", Partial::value(Value::Null));
        let before = f.heap.slot_count().unwrap();
        for _ in 0..10 {
            assert_eq!(
                done(f.make(tag, Value::Number(3.0))),
                BuiltinStep::Error(ErrorKind::Range)
            );
        }
        assert_eq!(before, f.heap.slot_count().unwrap());
    }
}

/// Suspend after a primitive receiver becomes observable. Later getter
/// calls must reuse precisely the same boxed object and see its mutations.
#[test]
fn exposed_primitive() {
    let mut f = Fixture::new(&Policy::default());
    let tag = f.text("en");
    let prototype = f.heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
    let get_lang = f.getter(prototype, "language");
    let get_cal = f.getter(prototype, "calendar");
    let step = f.make(tag, Value::Number(5.0));
    let CallStep::Call {
        receiver: Value::Object(wrapper),
        ..
    } = step
    else {
        panic!("expected getter")
    };
    assert_ne!(wrapper, prototype);
    let state = waiting(step, get_lang, wrapper, &[]);
    let region = f.text("TW");
    f.define(wrapper, "region", Partial::value(region));
    let zh = f.text("zh");
    let step = f.resume(state, Ok(zh));
    let state = waiting(step, get_cal, wrapper, &[]);
    let id = object(done(f.resume(state, Ok(Value::Undefined))));
    f.assert_text(id, LocaleMethod::ToString, "zh-TW");
}

/// An integer option uses the retained decimal formatter without reading
/// a guest override. Numeric only needs truthiness.
#[test]
fn integer_options() {
    let mut f = Fixture::new(&Policy::default());
    let proto = f.heap.intrinsic(Intrinsic::BigIntPrototype).unwrap();
    let formatter = f.heap.intrinsic(Intrinsic::BigIntToString).unwrap();
    f.getter(proto, "toString");
    let tag = f.text("en");
    let options = f.object(None);
    let value = Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1));
    f.define(options, "firstDayOfWeek", Partial::value(value));
    f.define(options, "numeric", Partial::value(value));
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = f.make(tag, Value::Object(options))
    else {
        panic!("expected integer conversion")
    };
    assert_eq!(callee, formatter);
    assert_eq!(receiver, value);
    assert!(args.as_ref().is_empty());
    let decimal = f.text("5");
    let id = object(done(f.resume(resume, Ok(decimal))));
    f.assert_text(id, LocaleMethod::ToString, "en-u-fw-fri-kn");
}

/// Result properties, indexed strings and the nested weekend array
/// publish together or roll back on a terminal fuel fault.
#[test]
fn information_rollback() {
    let setup = |policy: &Policy| {
        let mut f = Fixture::new(policy);
        let tag = f.text("ar-EG-u-ca-islamic-civil");
        let id = object(done(f.make(tag, Value::Undefined)));
        (f, id)
    };
    for policy in [Policy::default(), Policy::permissive()] {
        for method in [
            LocaleMethod::GetCalendars,
            LocaleMethod::GetHourCycles,
            LocaleMethod::GetWeekInfo,
            LocaleMethod::GetTextInfo,
            LocaleMethod::GetTimeZones,
        ] {
            let (mut f, id) = setup(&policy);
            object(f.method(id, method));
            let exact = f.budget.used(Resource::Fuel);
            for limit in [exact - 1, exact] {
                let mut limited = policy.clone();
                limited.set(Resource::Fuel, Limit::Finite(limit));
                let (mut f, id) = setup(&limited);
                let before = f.heap.slot_count().unwrap();
                let call = Call {
                    new_target: None,
                    receiver: Value::Object(id),
                    args: &[],
                };
                let result = ready(begin(&Local, &mut f.budget, &mut f.heap, method, call));
                if limit == exact {
                    object(done(result.unwrap()));
                } else {
                    assert!(
                        matches!(result, Err(Fault::Exhausted(Resource::Fuel))),
                        "{method:?}"
                    );
                    assert_eq!(f.heap.slot_count().unwrap(), before);
                }
            }
        }
    }
}

/// Changing a six-unit tag between host views can shorten its language.
/// A two-unit write must not publish a string measured at three units.
#[test]
fn shortened_language() {
    use jillclimb_heap::HeapHost;
    use jillclimb_policy::Host;

    struct Changing(Vec<u16>);

    impl Host for Changing {
        type Error = <Local as Host>::Error;

        fn cancelled(&self) -> bool {
            false
        }
    }

    impl HeapHost for Changing {
        type HeapSlots = <Local as HeapHost>::HeapSlots;
        type StringUnits = Self;

        async fn heap_slots(&self, count: usize) -> Result<Self::HeapSlots, Self::Error> {
            Local.heap_slots(count).await
        }

        async fn string_units(&self, count: usize) -> Result<Self, Self::Error> {
            Local.string_units(count).await.map(Self)
        }
    }

    impl AsRef<[u16]> for Changing {
        fn as_ref(&self) -> &[u16] {
            &self.0
        }
    }

    impl AsMut<[u16]> for Changing {
        fn as_mut(&mut self) -> &mut [u16] {
            let original = b"azb-US".map(u16::from);
            if self.0.starts_with(&original) {
                self.0[..original.len()].copy_from_slice(&b"az-419".map(u16::from));
            }
            &mut self.0
        }
    }

    let host = Changing(Vec::new());
    let mut budget = Budget::new(&Policy::default());
    let mut heap = Heap::new();
    ready(heap.reserve(&host, &mut budget, 3, 9)).unwrap();
    let tag = heap.intern_str(&host, &mut budget, "azb-US").unwrap();
    let locale = heap
        .batch()
        .commit_locale(&host, &mut budget, tag, None)
        .unwrap();
    let call = Call {
        receiver: Value::Object(locale),
        new_target: None,
        args: &[],
    };
    let read = begin(&host, &mut budget, &mut heap, LocaleMethod::Language, call);
    assert!(matches!(ready(read), Err(Fault::InvalidState)));
    assert_eq!(heap.slot_count().unwrap(), 2);
}

/// Equal string slots must never substitute the tag saved before a
/// prototype getter. Reject even a throw before charging and allow retry.
#[test]
fn prototype_owner() {
    fn capture(f: &mut Fixture, language: &str) -> (Value, Resume) {
        let target = f.function();
        let getter = f.getter(target, "prototype");
        let tag = f.text(language);
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(target),
            args: &[tag],
        };
        let step = ready(begin(
            &Local,
            &mut f.budget,
            &mut f.heap,
            LocaleMethod::Constructor,
            call,
        ))
        .unwrap();
        (tag, waiting(step, getter, target, &[]))
    }

    let mut a = Fixture::new(&Policy::default());
    let mut b = Fixture::new(&Policy::default());
    let (tag, next) = capture(&mut a, "de-CH-x-abc");
    assert_eq!(capture(&mut b, "fr-BE-x-abc").0, tag);
    let before = b.budget.used(Resource::Fuel);
    let slots = b.heap.slot_count().unwrap();
    let input = a.object(None);
    a.hook(input);
    let CallStep::Call {
        resume: convert, ..
    } = a.make(Value::Object(input), Value::Undefined)
    else {
        panic!("missing tag conversion")
    };
    let options = a.object(None);
    a.getter(options, "language");
    let CallStep::Call { resume: read, .. } = a.make(tag, Value::Object(options)) else {
        panic!("missing option getter")
    };
    for heap in [&mut b.heap, &mut a.heap] {
        for pending in [next, convert, read] {
            for result in [Ok(Value::Null), Err(tag)] {
                let peer = ready(resume(&Local, &mut b.budget, heap, pending, result));
                assert!(matches!(peer, Err(Fault::InvalidState)), "{peer:?}");
            }
        }
    }
    assert_eq!(b.budget.used(Resource::Fuel), before);
    assert_eq!(b.heap.slot_count().unwrap(), slots);
    let id = object(done(a.resume(next, Ok(Value::Null))));
    a.assert_text(id, LocaleMethod::ToString, "de-CH-x-abc");
}
