#![forbid(unsafe_code)]
#![cfg(test)]

use std::future::poll_fn;
use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::Relaxed};
use std::task::{Context, Poll, Waker};

use jillclimb_call::{BuiltinStep, Call, ErrorKind};
use jillclimb_heap::{Heap, HeapHost, HeapSlot, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{DateMethod, Intrinsic, WellKnownSymbol};
use jillclimb_policy::{Budget, Capability, Fault, Host, Limit, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{PropertyKey, Value};

struct Realm {
    heap: Heap<Local>,
    budget: Budget,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self { heap, budget }
    }

    fn call(&mut self, method: DateMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        let new_target = if method == DateMethod::Constructor {
            Some(self.heap.intrinsic(Intrinsic::Date).unwrap())
        } else {
            None
        };
        ready(jillclimb_date_builtin::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            Call {
                receiver,
                new_target,
                args,
            },
        ))
        .unwrap()
    }

    fn create(&mut self, args: &[Value]) -> Value {
        let BuiltinStep::Return(date @ Value::Object(_)) =
            self.call(DateMethod::Constructor, Value::Undefined, args)
        else {
            panic!("expected Date object");
        };
        date
    }

    fn read(&mut self, method: DateMethod, receiver: Value) -> f64 {
        let BuiltinStep::Return(Value::Number(n)) = self.call(method, receiver, &[]) else {
            panic!("expected numeric result");
        };
        n
    }

    fn options(&mut self, fields: &[(&str, Value)]) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        let object = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        for &(name, value) in fields {
            let Value::String(key) = self.string(name) else {
                panic!("expected key");
            };
            ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
            assert!(
                self.heap
                    .define(
                        &Local,
                        &mut self.budget,
                        object,
                        PropertyKey::String(key),
                        Descriptor::data(value).into()
                    )
                    .unwrap()
            );
        }
        Value::Object(object)
    }

    fn string(&mut self, text: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }
}

struct Clock {
    reads: AtomicUsize,
    millis: AtomicI64,
    cancelled: Arc<AtomicBool>,
    on_write: Arc<AtomicBool>,
    pending: bool,
}

impl Clock {
    fn new(millis: i64) -> Self {
        Self {
            reads: AtomicUsize::new(0),
            millis: AtomicI64::new(millis),
            cancelled: Arc::default(),
            on_write: Arc::default(),
            pending: false,
        }
    }
}

impl Host for Clock {
    type Error = <Local as Host>::Error;

    fn cancelled(&self) -> bool {
        self.cancelled.load(Relaxed)
    }

    fn utc_millis(&self) -> impl Future<Output = Result<Option<i64>, Self::Error>> {
        self.reads.fetch_add(1, Relaxed);
        poll_fn(|_| {
            if self.pending {
                Poll::Pending
            } else {
                Poll::Ready(Ok(Some(self.millis.load(Relaxed))))
            }
        })
    }
}

impl HeapHost for Clock {
    type HeapSlots = ClockSlots;
    type StringUnits = <Local as HeapHost>::StringUnits;

    async fn heap_slots(&self, n: usize) -> Result<Self::HeapSlots, Self::Error> {
        Ok(ClockSlots {
            slots: Local.heap_slots(n).await?,
            cancelled: Arc::clone(&self.cancelled),
            on_write: Arc::clone(&self.on_write),
        })
    }

    fn string_units(
        &self,
        n: usize,
    ) -> impl Future<Output = Result<Self::StringUnits, Self::Error>> {
        Local.string_units(n)
    }
}

struct ClockSlots {
    slots: Vec<HeapSlot>,
    cancelled: Arc<AtomicBool>,
    on_write: Arc<AtomicBool>,
}

impl AsRef<[HeapSlot]> for ClockSlots {
    fn as_ref(&self) -> &[HeapSlot] {
        &self.slots
    }
}

impl AsMut<[HeapSlot]> for ClockSlots {
    fn as_mut(&mut self) -> &mut [HeapSlot] {
        if self.on_write.load(Relaxed) {
            self.cancelled.store(true, Relaxed);
        }
        &mut self.slots
    }
}

/// Cancellation at the last mutable buffer view cannot overwrite `[[DateValue]]`.
#[test]
fn cancelled_setter() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Clock::new(0);
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        ready(heap.reserve(&host, &mut budget, 1, 0)).unwrap();
        let kind = ObjectKind::Date(123.0);
        let id = heap.create_object(&host, &mut budget, kind, None).unwrap();
        host.on_write.store(true, Relaxed);
        assert!(matches!(
            ready(jillclimb_date_builtin::call(
                &host,
                &mut budget,
                &mut heap,
                DateMethod::SetTime,
                Call {
                    new_target: None,
                    receiver: Value::Object(id),
                    args: &[Value::Number(0.0)]
                }
            )),
            Err(Fault::Cancelled)
        ));
        assert_eq!(heap.kind(id).unwrap(), kind);
    }
}

/// A one-argument Date copies its internal time or parses a string. Copying
/// preserves milliseconds that are omitted by ordinary string conversion.
#[test]
fn constructor_and_getters() {
    let mut realm = Realm::new();
    let text = realm.string("1970-01-01T00:59:59.999+01:00");
    let date = realm.create(&[text]);
    let copy = realm.create(&[date]);
    assert_ne!(date, copy);
    for (method, expected) in [
        (DateMethod::GetTime, -1.0),
        (DateMethod::ValueOf, -1.0),
        (DateMethod::GetFullYear, 1969.0),
        (DateMethod::GetYear, 69.0),
        (DateMethod::GetUtcMonth, 11.0),
        (DateMethod::GetDay, 3.0),
        (DateMethod::GetDate, 31.0),
        (DateMethod::GetUtcHours, 23.0),
        (DateMethod::GetUtcMinutes, 59.0),
        (DateMethod::GetSeconds, 59.0),
        (DateMethod::GetMilliseconds, 999.0),
        (DateMethod::GetTimezoneOffset, 0.0),
    ] {
        assert_eq!(realm.read(method, copy), expected);
    }
    let iso = realm.string("1969-12-31T23:59:59.999Z");
    assert_eq!(
        realm.call(DateMethod::ToIsoString, date, &[]),
        BuiltinStep::Return(iso)
    );
    assert_eq!(
        realm.call(DateMethod::Parse, Value::Undefined, &[iso]),
        BuiltinStep::Return(Value::Number(-1.0))
    );
    let prototype = Value::Object(realm.heap.intrinsic(Intrinsic::DatePrototype).unwrap());
    assert_eq!(
        realm.call(DateMethod::GetTime, prototype, &[]),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Omitted optional fields retain defaults. Explicit undefined invalidates a
/// date, and only full-year, legacy year and time setters can recover it.
#[test]
fn setters_and_invalid_dates() {
    let mut realm = Realm::new();
    let date = realm.create(&[Value::Number(0.0)]);
    assert_eq!(
        realm.call(DateMethod::SetUtcHours, date, &[Value::Number(-1.0)]),
        BuiltinStep::Return(Value::Number(-3_600_000.0))
    );
    realm.call(
        DateMethod::SetMonth,
        date,
        &[Value::Number(0.0), Value::Undefined],
    );
    assert!(realm.read(DateMethod::GetTime, date).is_nan());
    assert!(realm.read(DateMethod::GetTimezoneOffset, date).is_nan());
    assert_eq!(
        realm.call(DateMethod::ToIsoString, date, &[]),
        BuiltinStep::Error(ErrorKind::Range)
    );
    let invalid = realm.string("Invalid Date");
    assert_eq!(
        realm.call(DateMethod::ToLocaleDateString, date, &[]),
        BuiltinStep::Return(invalid)
    );
    realm.call(DateMethod::SetSeconds, date, &[Value::Number(0.0)]);
    assert!(realm.read(DateMethod::GetTime, date).is_nan());
    realm.call(DateMethod::SetUtcFullYear, date, &[Value::Number(0.0)]);
    assert_eq!(realm.read(DateMethod::GetTime, date), -62_167_219_200_000.0);
    realm.call(DateMethod::SetYear, date, &[Value::Number(-0.9)]);
    assert_eq!(realm.read(DateMethod::GetFullYear, date), 1900.0);
    realm.call(DateMethod::SetTime, date, &[Value::Number(-0.9)]);
    assert_eq!(realm.read(DateMethod::GetTime, date).to_bits(), 0);
}

/// Coercion errors precede an invalid-date early return and cannot publish a
/// partial update. Extra arguments beyond a method's arity are ignored.
#[test]
fn coercion_order() {
    let mut realm = Realm::new();
    let symbol = Value::Symbol(realm.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    let date = realm.create(&[Value::Null]);
    let args = [Value::Number(10.0), symbol];
    for value in [0.0, f64::NAN] {
        realm.call(DateMethod::SetTime, date, &[Value::Number(value)]);
        assert_eq!(
            realm.call(DateMethod::SetSeconds, date, &args),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert_eq!(
            realm.read(DateMethod::GetTime, date).to_bits(),
            value.to_bits()
        );
    }
    assert_eq!(
        realm.call(DateMethod::SetTime, date, &args),
        BuiltinStep::Return(Value::Number(10.0))
    );
    assert_eq!(
        realm.call(DateMethod::Parse, date, &[symbol]),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let mut args = [Value::Number(0.0); 8];
    args[0] = realm.string("70");
    args[2] = Value::Boolean(true);
    args[7] = symbol;
    assert_eq!(
        realm.call(DateMethod::Utc, date, &args),
        BuiltinStep::Return(Value::Number(0.0))
    );
    assert!(realm.read(DateMethod::Utc, Value::Undefined).is_nan());
}

/// The three clock-reading paths use only the selected host. Date called as
/// a function ignores its arguments, even a symbol which cannot be coerced.
#[test]
fn explicit_clock() {
    let host = Clock::new(123);
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&host, &mut budget)).unwrap();
    let constructor = heap.intrinsic(Intrinsic::Date).unwrap();
    let symbol = heap.well_known(WellKnownSymbol::Iterator).unwrap();
    let mut invoke = |method, receiver, new_target, args: &[Value]| {
        ready(jillclimb_date_builtin::call(
            &host,
            &mut budget,
            &mut heap,
            method,
            Call {
                receiver,
                new_target,
                args,
            },
        ))
    };
    let now = invoke(DateMethod::Now, Value::Undefined, None, &[]).unwrap();
    assert_eq!(now, BuiltinStep::Return(Value::Number(123.0)));
    let BuiltinStep::Return(date) = invoke(
        DateMethod::Constructor,
        Value::Undefined,
        Some(constructor),
        &[],
    )
    .unwrap() else {
        panic!("expected a date");
    };
    assert_eq!(invoke(DateMethod::GetTime, date, None, &[]).unwrap(), now);
    let rendered = invoke(DateMethod::ToString, date, None, &[]).unwrap();
    assert_eq!(
        invoke(
            DateMethod::Constructor,
            Value::Undefined,
            None,
            &[Value::Symbol(symbol)]
        )
        .unwrap(),
        rendered
    );
    assert_eq!(host.reads.load(Relaxed), 3);
    host.millis.store(i64::MAX, Relaxed);
    assert!(matches!(
        invoke(DateMethod::Now, Value::Undefined, None, &[]),
        Err(Fault::InvalidState)
    ));
    assert_eq!(budget.used(Resource::HostOperations), 0);
}

/// A permissive policy grants no capability, and a zero host-operation
/// quota prevents the clock from being read even when it is available.
#[test]
fn denied_clock() {
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[],
    };
    let mut policy = Policy::permissive();
    let mut budget = Budget::new(&policy);
    assert!(matches!(
        ready(jillclimb_date_builtin::call(
            &Local,
            &mut budget,
            &mut Heap::new(),
            DateMethod::Now,
            call
        )),
        Err(Fault::MissingCapability(Capability::Clock))
    ));
    assert_eq!(budget.used(Resource::HostOperations), 0);
    let host = Clock::new(0);
    policy.set(Resource::HostOperations, Limit::Finite(0));
    let mut budget = Budget::new(&policy);
    assert!(matches!(
        ready(jillclimb_date_builtin::call(
            &host,
            &mut budget,
            &mut Heap::new(),
            DateMethod::Now,
            call
        )),
        Err(Fault::Exhausted(Resource::HostOperations))
    ));
    assert_eq!(host.reads.load(Relaxed), 0);
}

/// A cancelled or dropped pending clock request releases its host-operation
/// reservation but does not refund fuel. Cancellation survives unlimited quotas.
#[test]
fn suspended_clock() {
    for policy in [Policy::default(), Policy::permissive()] {
        let host = Clock {
            pending: true,
            ..Clock::new(0)
        };
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &[],
        };
        let mut context = Context::from_waker(Waker::noop());
        for cancel in [false, true] {
            {
                let mut request = pin!(jillclimb_date_builtin::call(
                    &host,
                    &mut budget,
                    &mut heap,
                    DateMethod::Now,
                    call
                ));
                assert!(request.as_mut().poll(&mut context).is_pending());
                if cancel {
                    host.cancelled.store(true, Relaxed);
                    assert!(matches!(
                        request.poll(&mut context),
                        Poll::Ready(Err(Fault::Cancelled))
                    ));
                }
            }
            assert_eq!(budget.used(Resource::HostOperations), 0);
        }
        assert_eq!(budget.used(Resource::Fuel), 2);
        assert_eq!(host.reads.load(Relaxed), 2);
    }
}

/// Date.parse converts primitive values to text. Generic prototype methods
/// reject invalid hints and nullish receivers before any guest callback.
#[test]
fn primitive_conversions() {
    let mut realm = Realm::new();
    assert_eq!(
        realm.call(
            DateMethod::Parse,
            Value::Undefined,
            &[Value::Number(1970.0)]
        ),
        BuiltinStep::Return(Value::Number(0.0))
    );
    let date = realm.create(&[Value::Boolean(true)]);
    let invalid = realm.string("default\0");
    let valid = realm.string("number");
    for (receiver, hint) in [(date, invalid), (date, Value::Null), (Value::Null, valid)] {
        assert_eq!(
            realm.call(DateMethod::ToPrimitive, receiver, &[hint]),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
    assert_eq!(
        realm.call(DateMethod::ToJson, Value::Null, &[]),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Annex B shares the original UTC formatter with toGMTString. The symbol
/// conversion method is configurable but not initially writable.
#[test]
fn prototype_alias_and_attributes() {
    let mut realm = Realm::new();
    let proto = realm.heap.intrinsic(Intrinsic::DatePrototype).unwrap();
    let mut method = |name: &str| {
        let Value::String(id) = realm.string(name) else {
            panic!("expected key");
        };
        let d = realm
            .heap
            .own(&Local, &mut realm.budget, proto, PropertyKey::String(id))
            .unwrap()
            .unwrap();
        assert!(d.configurable && !d.enumerable);
        let Kind::Data {
            value: Value::Object(id),
            writable: true,
        } = d.kind
        else {
            panic!("expected method");
        };
        id
    };
    assert_eq!(method("toGMTString"), method("toUTCString"));
    let key = PropertyKey::Symbol(realm.heap.well_known(WellKnownSymbol::ToPrimitive).unwrap());
    let d = realm
        .heap
        .own(&Local, &mut realm.budget, proto, key)
        .unwrap()
        .unwrap();
    assert!(d.configurable && !d.enumerable);
    assert!(matches!(
        d.kind,
        Kind::Data {
            value: Value::Object(_),
            writable: false
        }
    ));
}

/// A distinct new target supplies the prototype without changing the
/// internal Date brand.
#[test]
fn alternate_new_target() {
    let mut realm = Realm::new();
    let constructor = realm.heap.intrinsic(Intrinsic::Number).unwrap();
    let prototype = realm.heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(constructor),
        args: &[Value::Number(42.0)],
    };
    let result = ready(jillclimb_date_builtin::call(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        DateMethod::Constructor,
        call,
    ))
    .unwrap();
    let BuiltinStep::Return(Value::Object(id)) = result else {
        panic!("expected Date");
    };
    assert_eq!(realm.heap.prototype(id).unwrap(), Some(prototype));
    assert_eq!(realm.read(DateMethod::GetTime, Value::Object(id)), 42.0);
}

/// A non-finite component invalidates the stored date. An out-of-range
/// year may still be valid after month balancing in `MakeDay`.
#[test]
fn setter_clips_after_balancing() {
    let mut realm = Realm::new();
    let date = realm.create(&[Value::Number(0.0)]);
    let result = realm.call(DateMethod::SetUtcDate, date, &[Value::Number(f64::NAN)]);
    assert!(matches!(result, BuiltinStep::Return(Value::Number(n)) if n.is_nan()));
    assert!(realm.read(DateMethod::GetTime, date).is_nan());
    realm.call(DateMethod::SetTime, date, &[Value::Number(0.0)]);
    let result = realm.call(
        DateMethod::SetUtcFullYear,
        date,
        &[Value::Number(-300_000.0), Value::Number(3_600_000.0)],
    );
    assert_eq!(
        result,
        BuiltinStep::Return(Value::Number(-62_167_219_200_000.0))
    );
    assert_eq!(realm.read(DateMethod::GetUtcFullYear, date), 0.0);
}

/// Explicit options override supported English locale extensions and the
/// default UTC zone. Date and time methods choose different defaults.
#[test]
fn locale_fields() {
    let mut realm = Realm::new();
    let date = realm.create(&[Value::Number(0.0)]);
    let tag = realm.string("en-US-u-ca-iso8601-hc-h23-nu-latn");
    for (method, expected) in [
        (DateMethod::ToLocaleDateString, "1970-01-01"),
        (DateMethod::ToLocaleTimeString, "00:00:00"),
        (DateMethod::ToLocaleString, "1970-01-01, 00:00:00"),
    ] {
        let expected = realm.string(expected);
        assert_eq!(
            realm.call(method, date, &[tag]),
            BuiltinStep::Return(expected)
        );
    }
    let offset = realm.string("-01");
    let gregory = realm.string("gregory");
    let options = realm.options(&[
        ("timeZone", offset),
        ("calendar", gregory),
        ("hour12", Value::Boolean(true)),
    ]);
    let expected = realm.string("12/31/1969, 11:00:00 PM");
    assert_eq!(
        realm.call(DateMethod::ToLocaleString, date, &[tag, options]),
        BuiltinStep::Return(expected)
    );
}

/// Invalid dates short-circuit option reading. Valid dates reject malformed
/// values and conflicting styles, including otherwise ignored hour cycles.
#[test]
fn locale_errors() {
    let mut realm = Realm::new();
    let invalid = realm.create(&[Value::Undefined]);
    let text = realm.string("Invalid Date");
    assert_eq!(
        realm.call(
            DateMethod::ToLocaleString,
            invalid,
            &[Value::Null, Value::Null]
        ),
        BuiltinStep::Return(text)
    );
    let date = realm.create(&[Value::Number(0.0)]);
    for (name, value) in [
        ("calendar", "x"),
        ("hourCycle", "H23"),
        ("timeZone", "+00:00:00"),
        ("numberingSystem", ""),
        ("month", "compact"),
        ("fractionalSecondDigits", "3.1"),
        ("formatMatcher", "lookup"),
    ] {
        let value = realm.string(value);
        let options = realm.options(&[("hour12", Value::Boolean(true)), (name, value)]);
        assert_eq!(
            realm.call(
                DateMethod::ToLocaleString,
                date,
                &[Value::Undefined, options]
            ),
            BuiltinStep::Error(ErrorKind::Range)
        );
    }
    let style = realm.string("long");
    let options = realm.options(&[("dateStyle", style)]);
    assert_eq!(
        realm.call(
            DateMethod::ToLocaleTimeString,
            date,
            &[Value::Undefined, options]
        ),
        BuiltinStep::Error(ErrorKind::Type)
    );
    let options = realm.options(&[("dateStyle", style), ("month", style)]);
    assert_eq!(
        realm.call(
            DateMethod::ToLocaleString,
            date,
            &[Value::Undefined, options]
        ),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Sparse locale selection, canonicalization, option parsing and rendering
/// must compose on a small native stack.
#[test]
fn locale_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut realm = Realm::new();
            let date = realm.create(&[Value::Number(0.0)]);
            let fr = realm.string("fr");
            let en = realm.string("EN-u-Nu-Latn-Hc-H23");
            let locales = realm.options(&[("length", Value::Number(4.0)), ("0", fr), ("3", en)]);
            let zone = realm.string("+0530");
            let options = realm.options(&[("timeZone", zone)]);
            let expected = realm.string("05:30:00");
            assert_eq!(
                realm.call(DateMethod::ToLocaleTimeString, date, &[locales, options]),
                BuiltinStep::Return(expected)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Repeating an unobservable options conversion must not retain a
/// canonical locale spelling or boxed primitive alongside the result.
#[test]
fn disposable_options() {
    let mut js = Realm::new();
    let time = js.create(&[Value::Number(0.0)]);
    let locale = js.string("eng-US-u-HC-h24-NU-latn");
    for _ in 0..10 {
        let slots = js.heap.slot_count().unwrap();
        let output = js.call(
            DateMethod::ToLocaleTimeString,
            time,
            &[locale, Value::Number(17.0)],
        );
        let BuiltinStep::Return(Value::String(id)) = output else {
            panic!("missing result")
        };
        assert_eq!(js.heap.string(id).unwrap(), b"24:00:00".map(u16::from));
        assert!(js.heap.slot_count().unwrap() <= slots + 1);
    }
}
