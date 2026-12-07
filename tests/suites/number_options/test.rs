//! Resolve and render guest options using the same heap as Number.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_call::{BuiltinStep, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::Intrinsic;
use jillclimb_number_options::{Resolved, Service, Step};
use jillclimb_number_style::{Grouping, Options, Precision, Range};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Descriptor;
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, Value};

struct Realm {
    budget: Budget,
    heap: Heap<Local>,
}

impl Realm {
    fn new() -> Self {
        Self {
            budget: Budget::new(&Policy::default()),
            heap: Heap::new(),
        }
    }

    fn text(&mut self, data: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, data.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, data)
                .unwrap(),
        )
    }

    fn set(&mut self, id: ObjectId, key: &str, value: Value) {
        ready(self.heap.reserve(&Local, &mut self.budget, 2, key.len())).unwrap();
        let key = self.heap.intern_str(&Local, &mut self.budget, key).unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    id,
                    PropertyKey::String(key),
                    Descriptor::data(value).into(),
                )
                .unwrap()
        );
    }

    fn object(&mut self, fields: &[(&str, &str)]) -> ObjectId {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        let id = self
            .heap
            .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
            .unwrap();
        for &(name, data) in fields {
            let v = self.text(data);
            self.set(id, name, v);
        }
        id
    }

    fn parse(&mut self, locales: Value, options: Value) -> Result<Resolved, ErrorKind> {
        ready(jillclimb_number_options::resolve(
            &Local,
            &mut self.budget,
            &mut self.heap,
            locales,
            options,
        ))
        .unwrap()
    }

    fn options(&mut self, fields: &[(&str, &str)]) -> Result<Options, ErrorKind> {
        let object = self.object(fields);
        self.parse(Value::Undefined, Value::Object(object))
            .map(|r| r.options)
    }

    fn format(&mut self, fields: &[(&str, &str)], number: f64) -> String {
        let object = Value::Object(self.object(fields));
        let step = ready(jillclimb_number_format_builtin::locale_string(
            &Local,
            &mut self.budget,
            &mut self.heap,
            number,
            Value::Undefined,
            object,
        ))
        .unwrap();
        let BuiltinStep::Return(Value::String(id)) = step else {
            panic!("{step:?}")
        };
        String::from_utf16(self.heap.string(id).unwrap()).unwrap()
    }
}

/// Style and notation jointly determine the default fractional precision.
#[test]
fn presentation() {
    let mut js = Realm::new();
    assert_eq!(
        js.format(&[("style", "currency"), ("currency", "jPy")], 1234.56),
        "¥1,235"
    );
    assert_eq!(
        js.format(
            &[
                ("style", "currency"),
                ("currency", "USD"),
                ("currencySign", "accounting")
            ],
            -1.2
        ),
        "($1.20)"
    );
    assert_eq!(
        js.format(
            &[
                ("style", "currency"),
                ("currency", "JPY"),
                ("notation", "scientific")
            ],
            12.5
        ),
        "¥1.25E1"
    );
    assert_eq!(js.format(&[("style", "percent")], 0.995), "100%");
    assert_eq!(
        js.format(
            &[
                ("style", "unit"),
                ("unit", "foot-per-meter"),
                ("unitDisplay", "long")
            ],
            -3.0
        ),
        "-3 feet per meter"
    );
    assert_eq!(
        js.format(
            &[("notation", "compact"), ("compactDisplay", "long")],
            1234.0
        ),
        "1.2 thousand"
    );
    assert_eq!(
        js.format(
            &[
                ("minimumFractionDigits", "2"),
                ("maximumFractionDigits", "2"),
                ("roundingIncrement", "5"),
                ("roundingMode", "halfEven")
            ],
            1.125
        ),
        "1.10"
    );
}

/// Validate options even for an unrelated style and reject missing
/// currency or unit before reading options that follow it.
#[test]
fn errors() {
    let mut js = Realm::new();
    for field in [
        ("currency", "xyz1"),
        ("currencyDisplay", "CODE"),
        ("currencySign", "negative"),
        ("unit", "metre"),
        ("unitDisplay", "narrower"),
        ("localeMatcher", "LOOKUP"),
        ("numberingSystem", "xy"),
        ("compactDisplay", "full"),
        ("signDisplay", "sometimes"),
        ("roundingIncrement", "3"),
        ("roundingMode", "away"),
        ("roundingPriority", "more"),
        ("trailingZeroDisplay", "strip"),
        ("minimumIntegerDigits", "21.1"),
        ("maximumFractionDigits", "100.9"),
        ("maximumSignificantDigits", "NaN"),
    ] {
        assert_eq!(js.options(&[field]), Err(ErrorKind::Range), "{field:?}");
    }
    for fields in [
        [("style", "currency"), ("currencyDisplay", "invalid")],
        [("style", "unit"), ("unitDisplay", "invalid")],
        [
            ("roundingIncrement", "5"),
            ("minimumSignificantDigits", "1"),
        ],
    ] {
        assert_eq!(js.options(&fields), Err(ErrorKind::Type));
    }
    let tag = js.text("EN-us-u-NU-LATN");
    assert!(
        js.parse(tag, Value::Undefined)
            .unwrap()
            .locale_units()
            .eq("en-US-u-nu-latn".encode_utf16())
    );
}

/// Fraction properties are read before significant properties but
/// conversion of inactive values must never take place.
#[test]
fn active_ranges() {
    let mut js = Realm::new();
    let object = js.object(&[("maximumSignificantDigits", "4.9")]);
    js.set(
        object,
        "minimumFractionDigits",
        Value::BigInt(BigIntId::new(0)),
    );
    let result = js.parse(Value::Undefined, Value::Object(object)).unwrap();
    assert_eq!(
        result.options.digits.precision(),
        Precision::Significant(Range { min: 1, max: 4 })
    );
    let mixed = js.text("morePrecision");
    js.set(object, "roundingPriority", mixed);
    assert_eq!(
        js.parse(Value::Undefined, Value::Object(object)),
        Err(ErrorKind::Type)
    );
    js.set(object, "minimumSignificantDigits", Value::Number(6.0));
    assert_eq!(
        js.parse(Value::Undefined, Value::Object(object)),
        Err(ErrorKind::Range)
    );
    let object = js.object(&[("roundingIncrement", "3")]);
    js.set(
        object,
        "minimumSignificantDigits",
        Value::BigInt(BigIntId::new(0)),
    );
    assert_eq!(
        js.parse(Value::Undefined, Value::Object(object)),
        Err(ErrorKind::Range)
    );
}

/// Without a guest stack, deferred digit conversion stops without an
/// option result. Retrying with a continuation preserves the receiver.
#[test]
fn standalone_conversion_requires_guest_stack() {
    let mut budget = Budget::new(&Policy::default());
    let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let mut js = Realm { budget, heap };
    let convert = js.heap.intrinsic(Intrinsic::Number).unwrap();
    let digits = js.object(&[]);
    js.set(digits, "valueOf", Value::Object(convert));
    let options = js.object(&[]);
    js.set(options, "maximumFractionDigits", Value::Object(digits));
    let slots = js.heap.slot_count().unwrap();
    let memory = js.budget.used(Resource::MemoryBytes);
    let result = ready(jillclimb_number_options::resolve(
        &Local,
        &mut js.budget,
        &mut js.heap,
        Value::Undefined,
        Value::Object(options),
    ));
    assert!(matches!(result, Err(Fault::Unsupported)));
    let step = ready(jillclimb_number_options::begin(
        &Local,
        &mut js.budget,
        &mut js.heap,
        Value::Undefined,
        Value::Object(options),
        Service::NumberFormat,
    ))
    .unwrap();
    let Step::Invoke(CallStep::Call {
        callee,
        receiver,
        resume,
        ..
    }) = step
    else {
        panic!("{step:?}")
    };
    assert_eq!(callee, convert);
    assert_eq!(receiver, Value::Object(digits));
    let step = ready(jillclimb_number_options::resume(
        &Local,
        &mut js.budget,
        &mut js.heap,
        resume,
        Ok(Value::Number(0.0)),
    ))
    .unwrap();
    let Step::Ready(result) = step else {
        panic!("{step:?}")
    };
    assert_eq!(
        result.options.digits.precision(),
        Precision::Fraction(Range { min: 0, max: 0 })
    );
    assert_eq!(js.heap.slot_count().unwrap(), slots);
    assert_eq!(js.budget.used(Resource::MemoryBytes), memory);
    assert_eq!(js.budget.used(Resource::HostOperations), 0);
}

/// Boolean false disables grouping while the string "false" means the
/// notation-specific default. Inherited options remain observable.
#[test]
fn grouping() {
    let mut js = Realm::new();
    let parent = js.object(&[("notation", "compact"), ("useGrouping", "false")]);
    let child = js.object(&[]);
    assert!(
        js.heap
            .set_prototype(&Local, &mut js.budget, child, Some(parent))
            .unwrap()
    );
    let options = Value::Object(child);
    assert_eq!(
        js.parse(Value::Undefined, options)
            .unwrap()
            .options
            .grouping,
        Grouping::Min2
    );
    for value in [
        Value::Null,
        Value::Number(f64::NAN),
        Value::Boolean(false),
        js.text(""),
    ] {
        js.set(child, "useGrouping", value);
        assert_eq!(
            js.parse(Value::Undefined, options)
                .unwrap()
                .options
                .grouping,
            Grouping::Off
        );
    }
    js.set(child, "useGrouping", Value::Boolean(true));
    assert_eq!(
        js.parse(Value::Undefined, options)
            .unwrap()
            .options
            .grouping,
        Grouping::Always
    );
    js.set(child, "useGrouping", Value::Number(1.0));
    assert_eq!(js.parse(Value::Undefined, options), Err(ErrorKind::Range));
}

/// A supported, differing explicit option removes the locale extension.
/// An unsupported option leaves the supported request unchanged.
#[test]
fn numbering_overrides() {
    let mut js = Realm::new();
    let tag = js.text("en-AU-u-nu-mathbold");
    for (option, locale, system) in [
        ("LATN", "en", "latn"),
        ("Arab", "en", "arab"),
        ("native", "en-u-nu-mathbold", "mathbold"),
        ("MATHBOLD", "en-u-nu-mathbold", "mathbold"),
    ] {
        let options = js.object(&[("numberingSystem", option)]);
        let resolved = js.parse(tag, Value::Object(options)).unwrap();
        assert!(resolved.locale_units().eq(locale.encode_utf16()));
        assert_eq!(resolved.options.system.name(), system);
    }
    let unmatched = js.text("qaa-u-nu-arab");
    assert!(
        js.parse(unmatched, Value::Undefined)
            .unwrap()
            .locale_units()
            .eq("en".encode_utf16())
    );
    assert_eq!(
        js.format(&[("numberingSystem", "hanidec")], 120.9),
        "一二〇.九"
    );
}

/// Temporary wrappers and canonical tags must disappear after every
/// data-only resolution, including guest errors and terminal failures.
#[test]
fn scratch_is_released() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        let mut realm = Realm { budget, heap };
        let locales = realm.text("EN-latn-US-u-nu-arab");
        let primitive = Value::Number(42.0);
        let used = realm.heap.slot_count().unwrap();
        assert!(
            realm
                .parse(locales, primitive)
                .unwrap()
                .locale_units()
                .eq("en-u-nu-arab".encode_utf16())
        );
        assert_eq!(realm.parse(locales, Value::Null), Err(ErrorKind::Type));
        assert_eq!(realm.heap.slot_count().unwrap(), used);

        let invalid = realm.text("invalid");
        let proto = realm.heap.intrinsic(Intrinsic::NumberPrototype).unwrap();
        realm.set(proto, "style", invalid);
        let used = realm.heap.slot_count().unwrap();
        for _ in 0..4 {
            assert_eq!(realm.parse(locales, primitive), Err(ErrorKind::Range));
            assert_eq!(realm.heap.slot_count().unwrap(), used);
        }
        policy.set(Resource::Fuel, Limit::Finite(2));
        let mut low = Budget::new(&policy);
        let fault = ready(jillclimb_number_options::resolve(
            &Local,
            &mut low,
            &mut realm.heap,
            Value::Undefined,
            primitive,
        ))
        .unwrap_err();
        assert!(matches!(fault, Fault::Exhausted(Resource::Fuel)));
        assert_eq!(realm.heap.slot_count().unwrap(), used);
    }
}

/// Numeric option conversion must charge the entire string. A stop during
/// conversion is terminal and leaves no partial options or reservations.
#[test]
fn digit_option_fuel() {
    let spelling = format!("2{}", " ".repeat(4096));
    let fixture = |policy: &Policy| {
        let mut realm = Realm {
            budget: Budget::new(policy),
            heap: Heap::new(),
        };
        let options = Value::Object(realm.object(&[("maximumFractionDigits", &spelling)]));
        (realm, options)
    };
    let expected = Precision::Fraction(Range { min: 0, max: 2 });
    for mut policy in [Policy::default(), Policy::permissive()] {
        let (mut realm, options) = fixture(&policy);
        let start = realm.budget.used(Resource::Fuel);
        let result = realm.parse(Value::Undefined, options).unwrap();
        assert_eq!(result.options.digits.precision(), expected);
        let end = realm.budget.used(Resource::Fuel);
        assert!(end - start >= spelling.len());

        for limit in [start, start.midpoint(end), end - 1, end] {
            policy.set(Resource::Fuel, Limit::Finite(limit));
            let (mut realm, options) = fixture(&policy);
            let slots = realm.heap.slot_count().unwrap();
            let memory = realm.budget.used(Resource::MemoryBytes);
            let result = ready(jillclimb_number_options::resolve(
                &Local,
                &mut realm.budget,
                &mut realm.heap,
                Value::Undefined,
                options,
            ));
            if limit == end {
                assert_eq!(
                    result.unwrap().unwrap().options.digits.precision(),
                    expected
                );
                assert_eq!(realm.budget.used(Resource::Fuel), end);
            } else {
                assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
                assert!(matches!(
                    realm.budget.check(&Local),
                    Err(Fault::Exhausted(Resource::Fuel))
                ));
            }
            assert_eq!(realm.heap.slot_count().unwrap(), slots);
            assert_eq!(realm.budget.used(Resource::MemoryBytes), memory);
            assert_eq!(realm.budget.used(Resource::HostOperations), 0);
        }
    }
}

/// Plural rules skip currency and digit-system fields. The same compact
/// defaults and active bounds apply to both services.
#[test]
fn plural_precision() {
    let mut realm = Realm::new();
    let fields = [
        ("type", "ordinal"),
        ("notation", "compact"),
        ("compactDisplay", "long"),
        ("roundingMode", "floor"),
        ("trailingZeroDisplay", "stripIfInteger"),
    ];
    let format = realm.options(&fields).unwrap();
    let id = realm.object(&fields);
    let invalid = realm.text("bad_value");
    for key in ["numberingSystem", "style", "useGrouping", "signDisplay"] {
        realm.set(id, key, invalid);
    }
    let step = ready(jillclimb_number_options::begin(
        &Local,
        &mut realm.budget,
        &mut realm.heap,
        Value::Undefined,
        Value::Object(id),
        jillclimb_number_options::Service::PluralRules,
    ))
    .unwrap();
    let jillclimb_number_options::Step::Plural(rules) = step else {
        panic!("{step:?}")
    };
    assert_eq!(rules.kind, jillclimb_number_style::PluralKind::Ordinal);
    assert_eq!(rules.digits, format.digits);
    assert_eq!(rules.mode, format.mode);
    assert_eq!(rules.notation, format.notation);
    assert_eq!(rules.trailing, format.trailing);
}
