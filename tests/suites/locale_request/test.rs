#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap, ProxyKind, ProxySlots};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ReflectMethod, StringMethod, WellKnownSymbol};
use jillclimb_locale_list::Available;
use jillclimb_locale_request::{Goal, ListResume, ListStep, Step};
use jillclimb_numbering_system::System;
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Change, Descriptor, Partial};
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, StringId, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
    hook: ObjectId,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        let mut budget = Budget::new(policy);
        let mut heap = Heap::new();
        let slots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 64;
        ready(heap.reserve(&Local, &mut budget, slots, 256)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        heap.create_well_known(&Local, &mut budget, WellKnownSymbol::ToPrimitive)
            .unwrap();
        let hook = heap
            .create_object(
                &Local,
                &mut budget,
                ObjectKind::Builtin(Builtin::String(StringMethod::Constructor)),
                None,
            )
            .unwrap();
        Self { heap, budget, hook }
    }

    fn text(&mut self, tag: &str) -> StringId {
        self.heap.intern_str(&Local, &mut self.budget, tag).unwrap()
    }

    fn object(&mut self, kind: ObjectKind) -> ObjectId {
        self.heap
            .create_object(&Local, &mut self.budget, kind, None)
            .unwrap()
    }

    fn property(&mut self, object: ObjectId, name: &str, value: Option<Value>) {
        let key = PropertyKey::String(self.text(name));
        let desc = if let Some(value) = value {
            Descriptor::data(value).into()
        } else {
            Partial {
                change: Change::Getter(Some(self.hook)),
                ..Partial::default()
            }
        };
        assert!(
            self.heap
                .define(&Local, &mut self.budget, object, key, desc)
                .unwrap()
        );
    }

    fn convertible(&mut self) -> Value {
        let object = self.object(ObjectKind::Ordinary);
        let symbol = self.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap();
        let slot = Descriptor::data(Value::Object(self.hook)).into();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    object,
                    PropertyKey::Symbol(symbol),
                    slot
                )
                .unwrap()
        );
        Value::Object(object)
    }

    fn begin(&mut self, locales: Value, goal: Goal) -> Step {
        ready(jillclimb_locale_request::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            locales,
            goal,
        ))
        .unwrap()
    }

    fn resume(&mut self, step: Step, result: Result<Value, Value>) -> Step {
        let Step::Invoke(CallStep::Call { callee, resume, .. }) = step else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.hook);
        ready(jillclimb_locale_request::resume(
            &Local,
            &mut self.budget,
            &mut self.heap,
            resume,
            result,
        ))
        .unwrap()
    }

    fn reply(&mut self, state: ListResume, value: Value) -> ListStep {
        ready(jillclimb_locale_request::reply(
            &Local,
            &mut self.budget,
            &mut self.heap,
            state,
            Ok(value),
        ))
        .unwrap()
    }

    fn call(&self, step: ListStep, hint: &str) -> (Value, ListResume) {
        let ListStep::Invoke(CallStep::Call {
            callee,
            receiver,
            args,
            resume,
        }) = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, self.hook);
        if hint.is_empty() {
            assert!(args.as_ref().is_empty());
        } else {
            let [Value::String(id)] = args.as_ref() else {
                panic!()
            };
            assert_eq!(
                self.heap.string(*id).unwrap(),
                hint.encode_utf16().collect::<Vec<_>>()
            );
        }
        (receiver, resume)
    }
}

fn selected(step: Step) -> Option<StringId> {
    let Step::Ready(tag) = step else {
        panic!("{step:?}")
    };
    tag
}

fn abrupt(step: Step) -> BuiltinStep {
    let Step::Invoke(CallStep::Complete(error)) = step else {
        panic!("{step:?}")
    };
    error
}

/// A locale internal slot bypasses ordinary conversion. Service matching
/// considers aliases, and every goal still rejects a later invalid tag.
#[test]
fn selection_and_validation() {
    let mut r = Realm::new(&Policy::default());
    let private = r.text("qaa");
    let locale = r
        .heap
        .batch()
        .commit_locale(&Local, &mut r.budget, private, None)
        .unwrap();
    r.property(locale, "toString", None);
    assert_eq!(
        selected(r.begin(Value::Object(locale), Goal::First)),
        Some(private)
    );
    assert_eq!(selected(r.begin(Value::Undefined, Goal::First)), None);
    let english = r.text("ENG-u-nu-latn");
    let list = r.object(ObjectKind::Ordinary);
    r.property(list, "length", Some(Value::Number(5.0)));
    r.property(list, "1", Some(Value::Object(locale)));
    r.property(list, "2", Some(Value::String(english)));
    let locales = Value::Object(list);
    let number = Goal::Available(Available::Number);
    assert_eq!(selected(r.begin(locales, Goal::First)), Some(private));
    assert_eq!(selected(r.begin(locales, number)), Some(english));
    assert_eq!(selected(r.begin(locales, Goal::Validate)), None);
    let invalid = r.text("en-US-US");
    for (value, err) in [
        (Value::String(invalid), ErrorKind::Range),
        (Value::Undefined, ErrorKind::Type),
    ] {
        r.property(list, "4", Some(value));
        let slots = r.heap.slot_count().unwrap();
        for goal in [Goal::First, number, Goal::Validate] {
            assert_eq!(abrupt(r.begin(locales, goal)), BuiltinStep::Error(err));
            assert_eq!(r.heap.slot_count().unwrap(), slots);
        }
    }
}

/// A false Has trap skips Get. A true result requires a fresh read,
/// including a shadowing data property installed by the trap.
#[test]
fn intercepted_presence() {
    let mut r = Realm::new(&Policy::default());
    for method in [ReflectMethod::Get, ReflectMethod::Has] {
        let builtin = Builtin::Reflect(method);
        let callee = r.object(ObjectKind::Builtin(builtin));
        r.heap
            .install_intrinsic(builtin.original().unwrap(), callee)
            .unwrap();
    }
    let proxy = r.object(ObjectKind::Proxy {
        kind: ProxyKind::Constructor,
        slots: Some(ProxySlots {
            target: r.hook,
            handler: r.hook,
        }),
    });
    let list = r
        .heap
        .create_object(&Local, &mut r.budget, ObjectKind::Ordinary, Some(proxy))
        .unwrap();
    r.property(list, "length", Some(Value::Number(3.0)));
    let get = r.heap.intrinsic(Intrinsic::ReflectGet).unwrap();
    let has = r.heap.intrinsic(Intrinsic::ReflectHas).unwrap();
    let keys = [r.text("0"), r.text("1"), r.text("2")];
    let inspect = |step: ListStep, expected, values: &[Value]| {
        let ListStep::Invoke(CallStep::Call {
            callee,
            args,
            resume,
            ..
        }) = step
        else {
            panic!("{step:?}")
        };
        assert_eq!(callee, expected);
        assert_eq!(args.as_ref(), values);
        resume
    };
    let got = ready(jillclimb_locale_request::list(
        &Local,
        &mut r.budget,
        &mut r.heap,
        Value::Object(list),
    ))
    .unwrap();
    let ListStep::Length { cursor, length: 3 } = got else {
        panic!("{got:?}")
    };
    let got = ready(jillclimb_locale_request::next(
        &Local,
        &mut r.budget,
        &mut r.heap,
        cursor,
    ))
    .unwrap();
    let owner = Value::Object(proxy);
    let resume = inspect(got, has, &[owner, Value::String(keys[0])]);
    let got = r.reply(resume, Value::Boolean(false));
    let resume = inspect(got, has, &[owner, Value::String(keys[1])]);
    let locale = Value::String(r.text("tr"));
    r.property(list, "1", Some(locale));
    let got = r.reply(resume, Value::Boolean(true));
    let ListStep::Item { tag, cursor, .. } = got else {
        panic!("{got:?}")
    };
    assert_eq!(tag, locale);
    let got = ready(jillclimb_locale_request::next(
        &Local,
        &mut r.budget,
        &mut r.heap,
        cursor,
    ))
    .unwrap();
    let resume = inspect(got, has, &[owner, Value::String(keys[2])]);
    let got = r.reply(resume, Value::Boolean(true));
    let resume = inspect(
        got,
        get,
        &[owner, Value::String(keys[2]), Value::Object(list)],
    );
    assert!(matches!(
        r.reply(resume, Value::Undefined),
        ListStep::Invoke(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)))
    ));
}

/// Boxed receivers persist across getters. The captured length stays
/// fixed while later indexed properties are observed when reached.
#[test]
fn resumable_candidate_stream() {
    let mut r = Realm::new(&Policy::default());
    let proto = r.object(ObjectKind::Ordinary);
    r.heap
        .install_intrinsic(Intrinsic::NumberPrototype, proto)
        .unwrap();
    r.property(proto, "length", None);
    r.property(proto, "2", None);
    let value = r.convertible();
    let english = Value::String(r.text("eng"));
    let turkish = Value::String(r.text("tur"));
    let step = ready(jillclimb_locale_request::list(
        &Local,
        &mut r.budget,
        &mut r.heap,
        Value::Number(7.0),
    ))
    .unwrap();
    let (receiver, pending) = r.call(step, "");
    let Value::Object(wrapper) = receiver else {
        panic!()
    };
    let step = r.reply(pending, value);
    let (subject, pending) = r.call(step, "number");
    assert_eq!(subject, value);
    let ListStep::Length { length: 3, cursor } = r.reply(pending, Value::Number(3.8)) else {
        panic!()
    };
    r.property(wrapper, "1", Some(english));
    r.property(wrapper, "length", Some(Value::Number(0.0)));
    let ListStep::Item {
        tag,
        language,
        cursor,
    } = ready(jillclimb_locale_request::next(
        &Local,
        &mut r.budget,
        &mut r.heap,
        cursor,
    ))
    .unwrap()
    else {
        panic!()
    };
    assert_eq!(tag, english);
    assert_eq!(&language, b"en\0\0\0\0\0\0");
    let step = ready(jillclimb_locale_request::next(
        &Local,
        &mut r.budget,
        &mut r.heap,
        cursor,
    ))
    .unwrap();
    let (subject, pending) = r.call(step, "");
    assert_eq!(subject, receiver);
    let step = r.reply(pending, value);
    let (subject, pending) = r.call(step, "string");
    assert_eq!(subject, value);
    let ListStep::Item {
        tag,
        language,
        cursor,
    } = r.reply(pending, turkish)
    else {
        panic!()
    };
    assert_eq!(tag, turkish);
    assert_eq!(&language, b"tr\0\0\0\0\0\0");
    assert!(matches!(
        ready(jillclimb_locale_request::next(
            &Local,
            &mut r.budget,
            &mut r.heap,
            cursor
        ))
        .unwrap(),
        ListStep::End
    ));
}

/// Bare primitive elements and primitives produced by object conversion
/// have distinct error rules. A failed list cannot publish its first tag.
#[test]
fn element_types_and_abrupt_conversion() {
    let mut r = Realm::new(&Policy::default());
    let array = r.object(ObjectKind::Ordinary);
    r.property(array, "length", Some(Value::Number(1.0)));
    let list = Value::Object(array);
    let symbol = Value::Symbol(r.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let nan = Value::Number(f64::NAN);
    for v in [
        Value::Null,
        nan,
        Value::Undefined,
        symbol,
        Value::Boolean(false),
    ] {
        r.property(array, "0", Some(v));
        assert_eq!(
            abrupt(r.begin(list, Goal::First)),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
    let object = r.convertible();
    r.property(array, "0", Some(object));
    for (v, error) in [
        (
            Ok(Value::BigInt(BigIntId::new(0))),
            BuiltinStep::Error(ErrorKind::Range),
        ),
        (Ok(symbol), BuiltinStep::Error(ErrorKind::Type)),
        (
            Ok(Value::Boolean(true)),
            BuiltinStep::Error(ErrorKind::Range),
        ),
        (Err(object), BuiltinStep::Throw(object)),
    ] {
        let step = r.begin(list, Goal::First);
        assert_eq!(abrupt(r.resume(step, v)), error);
    }
    r.property(array, "1", Some(Value::Undefined));
    r.property(array, "length", Some(Value::Number(2.0)));
    let step = r.begin(list, Goal::First);
    let slots = r.heap.slot_count().unwrap();
    assert_eq!(
        abrupt(r.resume(step, Ok(nan))),
        BuiltinStep::Error(ErrorKind::Type)
    );
    assert_eq!(r.heap.slot_count().unwrap(), slots);
    r.property(array, "length", Some(Value::Number(1.0)));
    let step = r.begin(list, Goal::First);
    let id = selected(r.resume(step, Ok(nan))).unwrap();
    assert_eq!(r.heap.string(id).unwrap(), &b"NaN".map(u16::from));
}

/// Traversing holes consumes fuel after resumption even when all other
/// optional quotas are disabled.
#[test]
fn sparse_length_is_metered() {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(8192));
    let mut r = Realm::new(&policy);
    let object = r.object(ObjectKind::Ordinary);
    r.property(object, "length", None);
    let Step::Invoke(CallStep::Call { resume, .. }) =
        r.begin(Value::Object(object), Goal::Available(Available::Number))
    else {
        panic!()
    };
    let outcome = ready(jillclimb_locale_request::resume(
        &Local,
        &mut r.budget,
        &mut r.heap,
        resume,
        Ok(Value::Number(f64::INFINITY)),
    ));
    assert!(matches!(outcome, Err(Fault::Exhausted(Resource::Fuel))));
}

/// Inspect only the first matching locale's numbering system. Retain
/// the original request but release the canonicalized spelling.
#[test]
fn numbering_system_extension() {
    let mut r = Realm::new(&Policy::default());
    for (spelling, expected) in [
        ("EN-us-u-NU-arab", Some(System::Arab)),
        ("en-u-nu-mathbold", Some(System::Mathbold)),
        ("de-u-nu-latn", Some(System::Latn)),
        ("qaa-u-nu-latn", None),
        ("en-x-u-nu-latn", None),
        ("en-u-nu-unknown", None),
    ] {
        let id = r.text(spelling);
        let Step::Ready(selection) = r.begin(Value::String(id), Goal::Available(Available::Number))
        else {
            panic!()
        };
        let number = ready(jillclimb_locale_list::number(
            &Local,
            &mut r.budget,
            &mut r.heap,
            selection,
        ))
        .unwrap();
        assert_eq!(number.and_then(|number| number.extension), expected);
        assert!(
            spelling
                .encode_utf16()
                .eq(r.heap.string(id).unwrap().iter().copied())
        );
    }
    assert!(
        r.heap
            .find(&Local, &mut r.budget, &b"en-US-u-nu-arab".map(u16::from))
            .unwrap()
            .is_none()
    );
}

/// Canonical inspection only borrows the selected spelling. Roll back
/// temporary IDs on success, a consumer failure or budget exhaustion.
#[test]
fn selected_lease() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut r = Realm::new(&policy);
        let id = r.text("PT-pt-u-NU-arab");
        let slots = r.heap.slot_count().unwrap();
        let expected = b"pt-PT-u-nu-arab".map(u16::from);
        let mut checks = 0;
        for limit in 0..10_000 {
            let mut limits = policy.clone();
            limits.set(Resource::Fuel, Limit::Finite(limit));
            let mut budget = Budget::new(&limits);
            let mut heap = ready(r.heap.duplicate(&Local, budget.host_setup().budget())).unwrap();

            let result = ready(jillclimb_locale_list::with_selected(
                &Local,
                &mut budget,
                &mut heap,
                Some(id),
                |budget, tag| {
                    assert_eq!(tag, expected);
                    jillclimb_locale_list::system_keyword(&Local, budget, tag)
                },
            ));
            assert_eq!(heap.slot_count().unwrap(), slots);
            assert!(
                heap.find(&Local, &mut r.budget, &expected)
                    .unwrap()
                    .is_none()
            );
            match result {
                Err(Fault::Exhausted(Resource::Fuel)) => checks += 1,
                Ok(Some(Some(System::Arab))) => break,
                other => panic!("unexpected {other:?}"),
            }
        }
        assert!(checks > 0 && checks < 10_000);
        let result = ready(jillclimb_locale_list::with_selected(
            &Local,
            &mut r.budget,
            &mut r.heap,
            Some(id),
            |_, _| Err::<(), _>(Fault::InvalidState),
        ));
        assert!(matches!(result, Err(Fault::InvalidState)));
        assert_eq!(r.heap.slot_count().unwrap(), slots);
        assert!(
            r.heap
                .find(&Local, &mut r.budget, &expected)
                .unwrap()
                .is_none()
        );
    }
}

/// Equal string slots in separate heaps cannot redirect a locale selection.
#[test]
fn retained_selection() {
    let mut a = Realm::new(&Policy::default());
    let mut b = Realm::new(&Policy::default());
    let en = a.text("en");
    let fr = b.text("fr");
    assert_eq!(en, fr);
    let list = a.object(ObjectKind::Ordinary);
    a.property(list, "length", Some(Value::Number(2.0)));
    a.property(list, "0", Some(Value::String(en)));
    a.property(list, "1", None);
    let step = a.begin(Value::Object(list), Goal::First);
    let Step::Invoke(CallStep::Call { resume, .. }) = step else {
        panic!("{step:?}")
    };
    let fuel = b.budget.used(Resource::Fuel);
    for result in [Ok(Value::String(fr)), Err(Value::Null)] {
        let wrong = ready(jillclimb_locale_request::resume(
            &Local,
            &mut b.budget,
            &mut b.heap,
            resume,
            result,
        ));
        assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    }
    assert_eq!(b.budget.used(Resource::Fuel), fuel);
    assert!(matches!(a.resume(step, Ok(Value::String(en))), Step::Ready(Some(id)) if id == en));
}

/// A raw cursor also needs its original heap and payer before scanning.
#[test]
fn retained_cursor() {
    let mut a = Realm::new(&Policy::default());
    let mut b = Realm::new(&Policy::default());
    let tag = a.text("en");
    assert_eq!(tag, b.text("fr"));
    let ListStep::Length { cursor, .. } = ready(jillclimb_locale_request::list(
        &Local,
        &mut a.budget,
        &mut a.heap,
        Value::String(tag),
    ))
    .unwrap() else {
        panic!("expected a locale cursor")
    };
    let fuel = b.budget.used(Resource::Fuel);
    for heap in [&mut b.heap, &mut a.heap] {
        let wrong = ready(jillclimb_locale_request::next(
            &Local,
            &mut b.budget,
            heap,
            cursor,
        ));
        assert!(matches!(wrong, Err(Fault::InvalidState)));
    }
    assert_eq!(b.budget.used(Resource::Fuel), fuel);
    let valid = ready(jillclimb_locale_request::next(
        &Local,
        &mut a.budget,
        &mut a.heap,
        cursor,
    ))
    .unwrap();
    assert!(matches!(valid, ListStep::Item {language, ..} if &language[..2] == b"en"));
}
