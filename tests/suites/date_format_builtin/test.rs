#![forbid(unsafe_code)]
#![cfg(test)]

use std::collections::TryReserveError;

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{DateTimeFormatMethod, Intrinsic};
use jillclimb_policy::{Budget, Capability, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Descriptor, Kind};
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self { heap, budget }
    }

    fn execute(
        &mut self,
        method: DateTimeFormatMethod,
        receiver: Value,
        args: &[Value],
    ) -> BuiltinStep {
        ready(jillclimb_date_format_call::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            Call {
                receiver,
                args,
                new_target: None,
            },
        ))
        .map(complete)
        .unwrap()
    }

    fn call(&mut self, method: DateTimeFormatMethod, receiver: Value, args: &[Value]) -> Value {
        match self.execute(method, receiver, args) {
            BuiltinStep::Return(value) => value,
            other => panic!("{other:?}"),
        }
    }

    fn build(&mut self, locales: Value, options: Value) -> Value {
        self.call(
            DateTimeFormatMethod::Constructor,
            Value::Undefined,
            &[locales, options],
        )
    }

    fn invoke(
        &mut self,
        object: Value,
        value: Value,
    ) -> Result<BuiltinStep, Fault<TryReserveError>> {
        let bound = self.call(DateTimeFormatMethod::Format, object, &[]);
        let ObjectKind::FormatFunction(formatter) = self.heap.kind(id(bound)).unwrap() else {
            panic!("expected callable");
        };
        ready(jillclimb_date_format_call::invoke(
            &Local,
            &mut self.budget,
            &mut self.heap,
            formatter,
            Call {
                receiver: Value::Null,
                new_target: None,
                args: &[value],
            },
        ))
        .map(complete)
    }

    fn get(&mut self, object: Value, name: &str) -> Value {
        let units: Vec<_> = name.encode_utf16().collect();
        let Some(desc) = self
            .heap
            .lookup_units(&Local, &mut self.budget, id(object), &units)
            .unwrap()
        else {
            return Value::Undefined;
        };
        let Kind::Data { value, .. } = desc.kind else {
            panic!("expected data property");
        };
        value
    }

    fn text(&mut self, s: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, s.len())).unwrap();
        Value::String(self.heap.intern_str(&Local, &mut self.budget, s).unwrap())
    }

    fn options(&mut self, props: &[(&str, &str)]) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        let object = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        for &(name, text) in props {
            let value = self.text(text);
            let Value::String(name) = self.text(name) else {
                panic!()
            };
            ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
            assert!(
                self.heap
                    .define(
                        &Local,
                        &mut self.budget,
                        object,
                        PropertyKey::String(name),
                        Descriptor::data(value).into()
                    )
                    .unwrap()
            );
        }
        Value::Object(object)
    }

    fn string(&self, value: Value) -> String {
        let Value::String(key) = value else {
            panic!("expected string");
        };
        String::from_utf16(self.heap.string(key).unwrap()).unwrap()
    }

    fn parts(&mut self, list: Value) -> (String, Vec<String>) {
        let ObjectKind::Array { length, .. } = self.heap.kind(id(list)).unwrap() else {
            panic!("expected array");
        };
        let mut text = String::new();
        let mut sources = Vec::new();
        for i in 0..length {
            let record = self.get(list, &i.to_string());
            let kind = self.get(record, "type");
            assert!(!self.string(kind).is_empty());
            let value = self.get(record, "value");
            text.push_str(&self.string(value));
            let source = self.get(record, "source");
            if !matches!(source, Value::Undefined) {
                sources.push(self.string(source));
            }
        }
        (text, sources)
    }
}

fn complete(step: CallStep<jillclimb_date_format_call::Resume>) -> BuiltinStep {
    let CallStep::Complete(value) = step else {
        panic!("unexpected callback")
    };
    value
}

fn id(value: Value) -> ObjectId {
    let Value::Object(object) = value else {
        panic!("expected object");
    };
    object
}

/// Resolution preserves supported keywords unless overridden. Styles keep
/// individual pattern components out of the reusable resolved options.
#[test]
fn styles_and_extensions() {
    let mut js = Realm::new();
    let locale = js.text("en-US-u-ca-iso8601-nu-latn-hc-h24");
    let opts = js.options(&[
        ("hourCycle", "h11"),
        ("timeStyle", "long"),
        ("timeZone", "+0945"),
    ]);
    let object = js.build(locale, opts);
    assert_eq!(
        js.heap.prototype(id(object)).unwrap(),
        Some(
            js.heap
                .intrinsic(Intrinsic::DateTimeFormatPrototype)
                .unwrap()
        )
    );
    let resolved = js.call(DateTimeFormatMethod::ResolvedOptions, object, &[]);
    for (name, text) in [
        ("locale", "en-u-ca-iso8601-nu-latn"),
        ("calendar", "iso8601"),
        ("hourCycle", "h11"),
        ("timeStyle", "long"),
        ("timeZone", "+09:45"),
        ("numberingSystem", "latn"),
    ] {
        assert_eq!(js.get(resolved, name), js.text(text));
    }
    assert_eq!(js.get(resolved, "hour12"), Value::Boolean(true));
    for name in [
        "hour",
        "minute",
        "year",
        "dateStyle",
        "fractionalSecondDigits",
        "timeZoneName",
    ] {
        assert_eq!(js.get(resolved, name), Value::Undefined);
    }
    let again = js.build(locale, resolved);
    assert_ne!(again, object);
    let locales = js.options(&[("length", "4"), ("1", "fr"), ("2", "EN-us"), ("3", "en-US")]);
    let supported = js.call(
        DateTimeFormatMethod::SupportedLocalesOf,
        Value::Undefined,
        &[locales],
    );
    assert_eq!(js.get(supported, "length"), Value::Number(2.0));
    assert_eq!(js.get(supported, "0"), js.text("fr"));
    assert_eq!(js.get(supported, "1"), js.text("en-US"));
}

/// The format getter caches one callable per formatter. Omitting the date
/// requires a clock capability, while supplying a primitive never does.
#[test]
fn binding_and_clock() {
    let mut js = Realm::new();
    let object = js.build(Value::Undefined, Value::Undefined);
    let bound = js.call(DateTimeFormatMethod::Format, object, &[]);
    assert_eq!(bound, js.call(DateTimeFormatMethod::Format, object, &[]));
    assert_eq!(
        js.invoke(object, Value::Null).unwrap(),
        BuiltinStep::Return(js.text("1/1/1970"))
    );
    assert!(matches!(
        js.invoke(object, Value::Undefined),
        Err(Fault::MissingCapability(Capability::Clock))
    ));
    let invalid = js.text("NaN");
    assert_eq!(
        js.invoke(object, invalid).unwrap(),
        BuiltinStep::Error(ErrorKind::Range)
    );
    for method in [
        DateTimeFormatMethod::Format,
        DateTimeFormatMethod::ResolvedOptions,
        DateTimeFormatMethod::FormatToParts,
        DateTimeFormatMethod::FormatRange,
        DateTimeFormatMethod::FormatRangeToParts,
    ] {
        assert_eq!(
            js.execute(method, bound, &[]),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
    for method in [
        DateTimeFormatMethod::FormatRange,
        DateTimeFormatMethod::FormatRangeToParts,
    ] {
        for args in [
            &[][..],
            &[Value::Null],
            &[Value::Number(f64::NAN), Value::BigInt(BigIntId::new(0))],
        ] {
            assert_eq!(
                js.execute(method, object, args),
                BuiltinStep::Error(ErrorKind::Type)
            );
        }
        assert_eq!(
            js.execute(method, object, &[Value::Null, Value::Number(f64::INFINITY)]),
            BuiltinStep::Error(ErrorKind::Range)
        );
    }
}

/// Concatenating ordered parts reconstructs the string. Ranges collapse
/// through their selected precision and allow reversed endpoints.
#[test]
fn range_sources_and_text() {
    let mut js = Realm::new();
    let opts = js.options(&[("second", "numeric"), ("fractionalSecondDigits", "2")]);
    let object = js.build(Value::Undefined, opts);
    let value = Value::Number(877.0);
    assert_eq!(
        js.invoke(object, value).unwrap(),
        BuiltinStep::Return(js.text("0.87"))
    );
    let parts = js.call(DateTimeFormatMethod::FormatToParts, object, &[value]);
    assert_eq!(js.parts(parts), ("0.87".to_owned(), vec![]));
    for (end, expected, sources) in [
        (870.0, "0.87", vec!["shared"; 3]),
        (
            800.9,
            "0.87 – 0.80",
            vec![
                "startRange",
                "startRange",
                "startRange",
                "shared",
                "endRange",
                "endRange",
                "endRange",
            ],
        ),
    ] {
        let args = [value, Value::Number(end)];
        let string = js.call(DateTimeFormatMethod::FormatRange, object, &args);
        assert_eq!(js.string(string), expected);
        let list = js.call(DateTimeFormatMethod::FormatRangeToParts, object, &args);
        let (text, actual) = js.parts(list);
        assert_eq!(text, expected);
        assert_eq!(actual, sources);
    }
    let options = js.options(&[("year", "2-digit")]);
    let object = js.build(Value::Undefined, options);
    let year = js.call(
        DateTimeFormatMethod::FormatRange,
        object,
        &[Value::Null, Value::Number(3_155_760_000_000.0)],
    );
    assert_eq!(js.string(year), "70 – 70");
}

/// Long ranges and resolved options fit on a bounded native stack.
#[test]
fn bounded_stack() {
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(|| {
            let mut js = Realm::new();
            let locale = js.text("en-u-ca-iso8601-hc-h24-nu-latn");
            let options = js.options(&[
                ("weekday", "long"),
                ("era", "long"),
                ("year", "numeric"),
                ("month", "long"),
                ("day", "numeric"),
                ("dayPeriod", "long"),
                ("hour", "numeric"),
                ("minute", "numeric"),
                ("second", "numeric"),
                ("fractionalSecondDigits", "3"),
                ("timeZoneName", "long"),
                ("timeZone", "-23:59"),
            ]);
            let fmt = js.build(locale, options);
            let result = js.call(DateTimeFormatMethod::ResolvedOptions, fmt, &[]);
            assert_eq!(js.get(result, "fractionalSecondDigits"), Value::Number(3.0));
            let args = [Value::Number(-8.64e15), Value::Number(8.64e15)];
            let value = js.call(DateTimeFormatMethod::FormatRange, fmt, &args);
            let parts = js.call(DateTimeFormatMethod::FormatRangeToParts, fmt, &args);
            assert_eq!(js.parts(parts).0, js.string(value));
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A final missed fuel debit must discard the entire result, including any
/// earlier properties and parts written in its heap batch.
#[test]
fn exhausted_result() {
    for method in [
        DateTimeFormatMethod::ResolvedOptions,
        DateTimeFormatMethod::FormatRangeToParts,
    ] {
        let args = [Value::Number(0.0), Value::Number(86_400_000.0)];
        let mut completed = Realm::new();
        let fmt = completed.build(Value::Undefined, Value::Undefined);
        let result = completed.call(method, fmt, &args);
        let end = completed.budget.used(Resource::Fuel);
        let mut js = Realm::new();
        let fmt = js.build(Value::Undefined, Value::Undefined);
        let original = js.heap.kind(id(fmt)).unwrap();
        let Limit::Finite(limit) = js.budget.policy().limit(Resource::Fuel) else {
            panic!();
        };
        js.budget
            .charge(&Local, Resource::Fuel, limit - end + 1)
            .unwrap();
        let step = ready(jillclimb_date_format_call::begin(
            &Local,
            &mut js.budget,
            &mut js.heap,
            method,
            Call {
                receiver: fmt,
                args: &args,
                new_target: None,
            },
        ));
        assert!(matches!(step, Err(Fault::Exhausted(Resource::Fuel))));
        assert!(matches!(js.heap.kind(id(result)), Err(Fault::InvalidState)));
        assert_eq!(js.heap.kind(id(fmt)).unwrap(), original);
    }
}

/// Locale and overriding options select digits for every numeric part.
/// Surrogate pairs must remain intact in the parts and complete string.
#[test]
fn numbering_systems() {
    let mut js = Realm::new();
    let locale = js.text("en-u-ca-iso8601-hc-h24-nu-mathbold");
    let overrides = js.options(&[("numberingSystem", "ARAB")]);
    for (options, identifier, system, expected) in [
        (
            Value::Undefined,
            "en-u-ca-iso8601-hc-h24-nu-mathbold",
            "mathbold",
            "𝟏𝟗𝟕𝟎-𝟎𝟏-𝟎𝟏",
        ),
        (overrides, "en-u-ca-iso8601-hc-h24", "arab", "١٩٧٠-٠١-٠١"),
    ] {
        let fmt = js.build(locale, options);
        let resolved = js.call(DateTimeFormatMethod::ResolvedOptions, fmt, &[]);
        assert_eq!(js.get(resolved, "locale"), js.text(identifier));
        assert_eq!(js.get(resolved, "numberingSystem"), js.text(system));
        assert_eq!(
            js.invoke(fmt, Value::Null).unwrap(),
            BuiltinStep::Return(js.text(expected))
        );
        let parts = js.call(DateTimeFormatMethod::FormatToParts, fmt, &[Value::Null]);
        assert_eq!(js.parts(parts).0, expected);
    }
}

/// Returned links retain their case-normalized spelling. Unknown names
/// throw `RangeError`, and numeric zero retains a distinct identifier.
#[test]
fn named_identifiers() {
    let mut js = Realm::new();
    for (input, expected) in [
        ("atlantic/Jan_Mayen", "Atlantic/Jan_Mayen"),
        ("asia/CALCUTTA", "Asia/Calcutta"),
        (
            "America/Argentina/COMODRIVADAVIA",
            "America/Argentina/ComodRivadavia",
        ),
        ("Pacific/TRUK", "Pacific/Truk"),
        ("etc/gmt+0", "Etc/GMT+0"),
        ("-00:00", "+00:00"),
    ] {
        let options = js.options(&[("timeZone", input)]);
        let formatter = js.build(Value::Undefined, options);
        let resolved = js.call(DateTimeFormatMethod::ResolvedOptions, formatter, &[]);
        let zone = js.get(resolved, "timeZone");
        assert_eq!(js.string(zone), expected);
    }
    for bad in [
        "Etc/Unknown",
        "nowhere",
        "Asia/KOLKATA ",
        "UTC\0",
        "GMT+1",
        "Europe/Kİev",
    ] {
        let options = js.options(&[("timeZone", bad)]);
        assert!(matches!(
            js.execute(
                DateTimeFormatMethod::Constructor,
                Value::Undefined,
                &[Value::Undefined, options]
            ),
            BuiltinStep::Error(ErrorKind::Range)
        ));
    }
}

/// ECMA-402 Table 6 collapses equal local fields even when the displayed
/// offsets differ. Shared parts must take their label from the first instant.
#[test]
fn repeated_hour() {
    let mut js = Realm::new();
    let instants = [
        Value::Number(1_730_611_800_000.0),
        Value::Number(1_730_615_400_000.0),
    ];
    let fields = [
        ("timeZone", "America/New_York"),
        ("hourCycle", "h23"),
        ("hour", "numeric"),
        ("minute", "numeric"),
        ("timeZoneName", "longOffset"),
    ];
    for (length, expected) in [(4, "01:30"), (5, "01:30 GMT-04:00")] {
        let options = js.options(&fields[..length]);
        let fmt = js.build(Value::Undefined, options);
        let range = js.call(DateTimeFormatMethod::FormatRange, fmt, &instants);
        assert_eq!(js.string(range), expected);
        let list = js.call(DateTimeFormatMethod::FormatRangeToParts, fmt, &instants);
        let (joined, sources) = js.parts(list);
        assert_eq!(joined, expected);
        assert!(sources.iter().all(|s| s == "shared"));
        if length == 5 {
            let backwards = js.call(
                DateTimeFormatMethod::FormatRange,
                fmt,
                &[instants[1], instants[0]],
            );
            assert_eq!(js.string(backwards), "01:30 GMT-05:00");
        }
    }
}

/// A substituted payer cannot authorize a formatter's implicit clock request.
#[test]
fn clock_payer() {
    let mut js = Realm::new();
    let fmt = js.build(Value::Undefined, Value::Undefined);
    let mut other = Budget::new(&Policy::permissive());
    let call = Call {
        receiver: fmt,
        new_target: None,
        args: &[],
    };
    let result = ready(jillclimb_date_format_call::invoke(
        &Local,
        &mut other,
        &mut js.heap,
        id(fmt),
        call,
    ));
    assert!(matches!(result, Err(Fault::InvalidState)), "{result:?}");
    let result = ready(jillclimb_date_format_call::begin(
        &Local,
        &mut other,
        &mut js.heap,
        DateTimeFormatMethod::FormatToParts,
        call,
    ));
    assert!(matches!(result, Err(Fault::InvalidState)));
    let result = ready(jillclimb_date_format_call::locale(
        &Local,
        &mut other,
        &mut js.heap,
        jillclimb_date_format_call::TemporalClass::PlainDate,
        call,
    ));
    assert!(matches!(result, Err(Fault::InvalidState)));
    assert_eq!(other.used(Resource::Fuel), 0);
}

/// Only the issuing heap may accept a coercion result or its abrupt completion.
#[test]
fn conversion_owner() {
    let mut js = Realm::new();
    let mut other = Realm::new();
    let fmt = js.build(Value::Undefined, Value::Undefined);
    assert_eq!(fmt, other.build(Value::Undefined, Value::Undefined));
    let call = Call {
        receiver: fmt,
        new_target: None,
        args: &[fmt],
    };
    let CallStep::Call { resume, .. } = ready(jillclimb_date_format_call::invoke(
        &Local,
        &mut js.budget,
        &mut js.heap,
        id(fmt),
        call,
    ))
    .unwrap() else {
        panic!("expected conversion")
    };
    let before = other.budget.used(Resource::Fuel);
    let step = ready(jillclimb_date_format_call::resume(
        &Local,
        &mut other.budget,
        &mut js.heap,
        resume,
        Ok(Value::Null),
    ));
    assert!(matches!(step, Err(Fault::InvalidState)));
    for result in [Ok(Value::Null), Err(fmt)] {
        let step = ready(jillclimb_date_format_call::resume(
            &Local,
            &mut other.budget,
            &mut other.heap,
            resume,
            result,
        ));
        assert!(matches!(step, Err(Fault::InvalidState)), "{step:?}");
    }
    assert_eq!(other.budget.used(Resource::Fuel), before);
    let step = ready(jillclimb_date_format_call::resume(
        &Local,
        &mut js.budget,
        &mut js.heap,
        resume,
        Ok(Value::Null),
    ))
    .unwrap();
    assert_eq!(complete(step), BuiltinStep::Return(js.text("1/1/1970")));
}

/// The end value must survive a guest call during conversion of the start.
#[test]
fn range_end() {
    let mut js = Realm::new();
    let fmt = js.build(Value::Undefined, Value::Undefined);
    let call = Call {
        receiver: fmt,
        new_target: None,
        args: &[fmt, Value::Null],
    };
    let CallStep::Call { resume, .. } = ready(jillclimb_date_format_call::begin(
        &Local,
        &mut js.budget,
        &mut js.heap,
        DateTimeFormatMethod::FormatRange,
        call,
    ))
    .unwrap() else {
        panic!("expected conversion")
    };
    let step = ready(jillclimb_date_format_call::resume(
        &Local,
        &mut js.budget,
        &mut js.heap,
        resume,
        Ok(Value::Null),
    ))
    .unwrap();
    assert_eq!(complete(step), BuiltinStep::Return(js.text("1/1/1970")));
}
