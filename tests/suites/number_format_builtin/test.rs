//! ECMA-402 number formatter construction, invocation, result objects and range labels.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_bigint_store::BigInts;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{
    Intrinsic, NumberFormatMethod as Method, PluralRulesMethod, WellKnownSymbol,
};
use jillclimb_number_style::{PluralKind, PluralOptions};
use jillclimb_policy::{Budget, Fault, OwnedBudget, Policy};
use jillclimb_property::{Change, Descriptor, Partial};
use jillclimb_value::{ObjectId, PropertyKey, Value};

struct Realm {
    budget: OwnedBudget,
    heap: OwnedHeap<Local>,
    integers: BigInts<Local>,
}

impl Realm {
    fn new() -> Self {
        let mut budget = Budget::new(&Policy::default());
        let heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
        Self {
            budget,
            heap,
            integers: BigInts::new(),
        }
    }

    fn text(&mut self, text: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }

    fn get(&mut self, value: Value, name: &str) -> Value {
        jillclimb_locale_list::get_option(
            &Local,
            &mut self.budget,
            &self.heap,
            id(value),
            &name.encode_utf16().collect::<Vec<_>>(),
        )
        .unwrap()
    }

    fn set(&mut self, value: Value, name: &str, data: Value) {
        ready(self.heap.reserve(&Local, &mut self.budget, 2, name.len())).unwrap();
        let name = self
            .heap
            .intern_str(&Local, &mut self.budget, name)
            .unwrap();
        assert!(
            self.heap
                .define(
                    &Local,
                    &mut self.budget,
                    id(value),
                    PropertyKey::String(name),
                    Descriptor::data(data).into(),
                )
                .unwrap()
        );
    }

    fn fields(&mut self, object: Value) -> Vec<String> {
        let mut cursor = self
            .heap
            .own_keys(&Local, &mut self.budget, id(object))
            .unwrap();
        let mut fields = vec![];
        while let Some(PropertyKey::String(key)) = cursor
            .next(&Local, &mut self.budget, &mut self.heap)
            .unwrap()
        {
            fields.push(String::from_utf16(self.heap.string(key).unwrap()).unwrap());
        }
        fields
    }

    fn call(&mut self, method: Method, receiver: Value, args: &[Value]) -> BuiltinStep {
        let call = Call {
            receiver,
            args,
            new_target: None,
        };
        complete(
            ready(jillclimb_number_format_call::begin(
                &Local,
                &mut self.budget,
                &mut self.heap,
                &mut self.integers,
                method,
                call,
            ))
            .unwrap(),
        )
    }

    fn formatter(&mut self, fields: &[(&str, &str)]) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, 0)).unwrap();
        let options = Value::Object(
            self.heap
                .create_object(&Local, &mut self.budget, ObjectKind::Ordinary, None)
                .unwrap(),
        );
        for &(name, text) in fields {
            let text = self.text(text);
            self.set(options, name, text);
        }
        output(self.call(
            Method::Constructor,
            Value::Null,
            &[Value::Undefined, options],
        ))
    }

    fn invoke(&mut self, formatter: Value, args: &[Value]) -> BuiltinStep {
        let call = Call {
            receiver: Value::Undefined,
            args,
            new_target: None,
        };
        complete(
            ready(jillclimb_number_format_call::invoke(
                &Local,
                &mut self.budget,
                &mut self.heap,
                &mut self.integers,
                id(formatter),
                call,
            ))
            .unwrap(),
        )
    }

    fn supported(&mut self, call: Call<'_>) -> [BuiltinStep; 2] {
        let number = ready(jillclimb_number_format_call::begin(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.integers,
            Method::SupportedLocalesOf,
            call,
        ))
        .unwrap();
        let plural = ready(jillclimb_number_format_call::plural(
            &Local,
            &mut self.budget,
            &mut self.heap,
            &mut self.integers,
            PluralRulesMethod::SupportedLocalesOf,
            call,
        ))
        .unwrap();
        [complete(number), complete(plural)]
    }
}

fn complete(step: CallStep<jillclimb_number_format_call::Resume>) -> BuiltinStep {
    let CallStep::Complete(value) = step else {
        panic!("{step:?}")
    };
    value
}

/// Both static methods ignore the receiver and return fresh arrays with
/// canonical request tags. Locale validation precedes options validation.
#[test]
fn supported_locales() {
    let mut js = Realm::new();
    let locale = js.text("EN-us-u-nu-arab");
    let call = Call {
        receiver: Value::Null,
        new_target: None,
        args: &[locale],
    };
    let results = js.supported(call).map(output);
    assert_ne!(results[0], results[1]);
    for array in results {
        assert_eq!(js.get(array, "length"), Value::Number(1.0));
        assert_eq!(js.get(array, "0"), js.text("en-US-u-nu-arab"));
    }
    let invalid = js.text("en_US");
    for (request, expected) in [(invalid, ErrorKind::Range), (locale, ErrorKind::Type)] {
        let call = Call {
            args: &[request, Value::Null],
            ..call
        };
        assert_eq!(js.supported(call), [BuiltinStep::Error(expected); 2]);
    }
}

/// Non-constructible methods reject a new target before locale or brand
/// checks. A corrupt bound formatter link on an ordinary call is terminal.
#[test]
fn invalid_formatter_dispatch() {
    let mut js = Realm::new();
    let constructor = js.heap.intrinsic(Intrinsic::NumberFormat).unwrap();
    let call = Call {
        receiver: Value::Number(7.0),
        new_target: Some(constructor),
        args: &[js.text("en_US")],
    };
    let slots = js.heap.slot_count().unwrap();
    let expected = BuiltinStep::Error(ErrorKind::Type);
    assert_eq!(js.supported(call), [expected; 2]);
    let step = ready(jillclimb_number_format_call::locale(
        &Local,
        &mut js.budget,
        &mut js.heap,
        &mut js.integers,
        call.receiver,
        call,
    ))
    .unwrap();
    assert_eq!(complete(step), expected);

    let mut invoke = |new_target| {
        ready(jillclimb_number_format_call::invoke(
            &Local,
            &mut js.budget,
            &mut js.heap,
            &mut js.integers,
            constructor,
            Call { new_target, ..call },
        ))
    };
    assert_eq!(complete(invoke(call.new_target).unwrap()), expected);
    assert!(matches!(invoke(None), Err(Fault::InvalidState)));
    assert_eq!(js.heap.slot_count().unwrap(), slots);
}

/// A derived constructor's prototype is obtained before locale validation.
/// A thrown getter prevents construction and preserves the thrown value.
#[test]
fn derived_prototype() {
    let mut js = Realm::new();
    let getter = js.heap.intrinsic(Intrinsic::NumberFormat).unwrap();
    let kind = js.heap.kind(getter).unwrap();
    ready(js.heap.reserve(&Local, &mut js.budget, 3, 9)).unwrap();
    let target = js
        .heap
        .create_object(&Local, &mut js.budget, kind, None)
        .unwrap();
    let key = js
        .heap
        .intern_str(&Local, &mut js.budget, "prototype")
        .unwrap();
    let desc = Partial {
        change: Change::Getter(Some(getter)),
        ..Partial::default()
    };
    assert!(
        js.heap
            .define(
                &Local,
                &mut js.budget,
                target,
                PropertyKey::String(key),
                desc
            )
            .unwrap()
    );
    let invalid = js.text("bad_tag");
    for locales in [invalid, Value::Undefined] {
        let mut supplied = [locales];
        let call = Call {
            receiver: Value::Undefined,
            new_target: Some(target),
            args: &supplied,
        };
        let step = ready(jillclimb_number_format_call::begin(
            &Local,
            &mut js.budget,
            &mut js.heap,
            &mut js.integers,
            Method::Constructor,
            call,
        ))
        .unwrap();
        let CallStep::Call {
            callee,
            receiver,
            resume,
            ..
        } = step
        else {
            panic!("{step:?}")
        };
        // A recycled argument row cannot replace locales while the getter runs.
        supplied[0] = if locales == invalid {
            Value::Undefined
        } else {
            invalid
        };
        assert_ne!(supplied[0], locales);
        assert_eq!(callee, getter);
        assert_eq!(receiver, Value::Object(target));
        // Even when the target ID is live, this getter cannot construct in a peer realm.
        if locales == Value::Undefined {
            let mut peer = Realm::new();
            ready(peer.heap.reserve(&Local, &mut peer.budget, 1, 0)).unwrap();
            assert_eq!(
                target,
                peer.heap
                    .create_object(&Local, &mut peer.budget, kind, None)
                    .unwrap()
            );
            let fuel = peer.budget.used(jillclimb_policy::Resource::Fuel);
            let slots = peer.heap.slot_count().unwrap();
            let mixed = ready(jillclimb_number_format_call::resume(
                &Local,
                &mut peer.budget,
                &mut peer.heap,
                &mut js.integers,
                resume,
                Ok(Value::Object(target)),
            ));
            assert!(matches!(mixed, Err(Fault::InvalidState)), "{mixed:?}");
            assert_eq!(peer.budget.used(jillclimb_policy::Resource::Fuel), fuel);
            assert_eq!(peer.heap.slot_count().unwrap(), slots);
        }
        let mut finish = |reply| {
            complete(
                ready(jillclimb_number_format_call::resume(
                    &Local,
                    &mut js.budget,
                    &mut js.heap,
                    &mut js.integers,
                    resume,
                    reply,
                ))
                .unwrap(),
            )
        };
        assert_eq!(finish(Err(Value::Null)), BuiltinStep::Throw(Value::Null));
        let outcome = finish(Ok(Value::Object(target)));
        if locales == invalid {
            assert_eq!(outcome, BuiltinStep::Error(ErrorKind::Range));
        } else {
            assert_eq!(
                js.heap.prototype(id(output(outcome))).unwrap(),
                Some(target)
            );
        }
    }
}

fn output(step: BuiltinStep) -> Value {
    let BuiltinStep::Return(value) = step else {
        panic!("{step:?}")
    };
    value
}

fn id(value: Value) -> ObjectId {
    let Value::Object(id) = value else {
        panic!("{value:?}")
    };
    id
}

/// The bound function is cached per instance and ignores its caller's
/// receiver. Methods reject objects without the matching internal slot.
#[test]
fn identity() {
    let mut js = Realm::new();
    let formatter = js.formatter(&[]);
    let prototype = js.heap.intrinsic(Intrinsic::NumberFormatPrototype).unwrap();
    assert_eq!(js.heap.prototype(id(formatter)).unwrap(), Some(prototype));
    let function = output(js.call(Method::Format, formatter, &[]));
    assert_eq!(output(js.call(Method::Format, formatter, &[])), function);
    assert_eq!(
        js.heap.kind(id(function)).unwrap(),
        ObjectKind::FormatFunction(id(formatter))
    );
    assert_eq!(
        output(js.invoke(formatter, &[Value::Number(1234.5678)])),
        js.text("1,234.568")
    );
    assert_eq!(output(js.invoke(formatter, &[])), js.text("NaN"));
    for method in [
        Method::Format,
        Method::FormatToParts,
        Method::FormatRange,
        Method::FormatRangeToParts,
        Method::ResolvedOptions,
    ] {
        assert_eq!(
            js.call(method, Value::Object(prototype), &[]),
            BuiltinStep::Error(ErrorKind::Type)
        );
    }
}

/// Resolved fields follow ECMA-402 property order and omit inactive slots.
/// Changing a returned record has no effect on subsequent calls.
#[test]
fn resolved() {
    let mut js = Realm::new();
    let formatter = js.formatter(&[
        ("style", "currency"),
        ("currency", "gbp"),
        ("notation", "compact"),
    ]);
    let record = output(js.call(Method::ResolvedOptions, formatter, &[]));
    assert_eq!(
        js.fields(record),
        [
            "locale",
            "numberingSystem",
            "style",
            "currency",
            "currencyDisplay",
            "currencySign",
            "minimumIntegerDigits",
            "minimumFractionDigits",
            "maximumFractionDigits",
            "minimumSignificantDigits",
            "maximumSignificantDigits",
            "useGrouping",
            "notation",
            "compactDisplay",
            "signDisplay",
            "roundingIncrement",
            "roundingMode",
            "roundingPriority",
            "trailingZeroDisplay",
        ]
    );
    assert_eq!(js.get(record, "roundingPriority"), js.text("morePrecision"));
    assert_eq!(js.get(record, "currency"), js.text("GBP"));
    assert_eq!(
        js.get(record, "maximumSignificantDigits"),
        Value::Number(2.0)
    );
    js.set(record, "roundingMode", Value::Null);
    let fresh = output(js.call(Method::ResolvedOptions, formatter, &[]));
    assert_ne!(fresh, record);
    assert_eq!(js.get(fresh, "roundingMode"), js.text("halfExpand"));
    let units = js.formatter(&[
        ("style", "unit"),
        ("unit", "meter-per-second"),
        ("maximumSignificantDigits", "10"),
    ]);
    let record = output(js.call(Method::ResolvedOptions, units, &[]));
    assert_eq!(js.get(record, "unit"), js.text("meter-per-second"));
    assert_eq!(js.get(record, "minimumFractionDigits"), Value::Undefined);
}

/// Range identity uses the rendered endpoints, even when rounding and
/// a hidden sign make distinct numbers appear identical.
#[test]
fn range_parts() {
    let mut js = Realm::new();
    let formatter = js.formatter(&[("maximumFractionDigits", "0"), ("signDisplay", "never")]);
    let approx = [Value::Number(-1.1), Value::Number(1.2)];
    let text = output(js.call(Method::FormatRange, formatter, &approx));
    assert_eq!(text, js.text("~1"));
    let array = output(js.call(Method::FormatRangeToParts, formatter, &approx));
    let first = js.get(array, "0");
    assert_eq!(js.fields(first), ["type", "value", "source"]);
    assert_eq!(js.get(first, "type"), js.text("approximatelySign"));
    assert_eq!(js.get(first, "source"), js.text("shared"));
    let second = js.get(array, "1");
    assert_eq!(js.get(second, "source"), js.text("shared"));
    let reversed = [Value::Number(4.0), Value::Number(2.0)];
    let text = output(js.call(Method::FormatRange, formatter, &reversed));
    assert_eq!(text, js.text("4–2"));
    let array = output(js.call(Method::FormatRangeToParts, formatter, &reversed));
    for (i, expected) in [("0", "startRange"), ("1", "shared"), ("2", "endRange")] {
        let part = js.get(array, i);
        assert_eq!(js.get(part, "source"), js.text(expected));
    }
    let array = output(js.call(Method::FormatToParts, formatter, &reversed));
    let first = js.get(array, "0");
    assert_eq!(js.fields(first), ["type", "value"]);
}

/// Both conversions happen before looking for NaN. Missing endpoints
/// reject before either conversion.
#[test]
fn invalid_range() {
    let mut js = Realm::new();
    let formatter = js.formatter(&[]);
    let nan = Value::Number(f64::NAN);
    let symbol = Value::Symbol(js.heap.well_known(WellKnownSymbol::Iterator).unwrap());
    for method in [Method::FormatRange, Method::FormatRangeToParts] {
        for args in [
            [nan, symbol],
            [formatter, Value::Undefined],
            [Value::Undefined, formatter],
        ] {
            assert_eq!(
                js.call(method, formatter, &args),
                BuiltinStep::Error(ErrorKind::Type)
            );
        }
        assert_eq!(
            js.call(method, formatter, &[nan, Value::Null]),
            BuiltinStep::Error(ErrorKind::Range)
        );
    }
}

/// Strings retain exact low digits and distinguish an arbitrarily small
/// positive tail from a half-even tie.
#[test]
fn exact_strings() {
    let mut js = Realm::new();
    let formatter = js.formatter(&[("maximumFractionDigits", "0"), ("roundingMode", "halfEven")]);
    for (input, expected) in [
        ("9007199254740993", "9,007,199,254,740,993"),
        ("0x20000000000001", "9,007,199,254,740,993"),
        ("-0.5", "-0"),
        ("+Infinity", "∞"),
        ("-1e-4000", "-0"),
        ("0x1_1", "NaN"),
    ] {
        let input = js.text(input);
        assert_eq!(output(js.invoke(formatter, &[input])), js.text(expected));
    }
    let tie = js.text("12.5");
    let above = js.text(&format!("12.5{}1", "0".repeat(1800)));
    let range = output(js.call(Method::FormatRange, formatter, &[tie, above]));
    assert_eq!(range, js.text("12–13"));
    let high = js.text("1e500");
    assert_eq!(output(js.invoke(formatter, &[high])), js.text("∞"));
}

/// Long fraction ranges and a bound getter execute without recursively
/// growing the native call stack.
#[test]
fn small_native_stack() {
    let mut js = Realm::new();
    std::thread::Builder::new()
        .stack_size(64 * 1024)
        .spawn(move || {
            let formatter = js.formatter(&[("minimumFractionDigits", "100")]);
            let getter = output(js.call(Method::Format, formatter, &[]));
            assert!(js.heap.kind(id(getter)).unwrap().is_callable());
            let value = output(js.invoke(formatter, &[Value::Number(f64::MAX)]));
            let Value::String(text) = value else {
                panic!("missing text")
            };
            assert_eq!(js.heap.string(text).unwrap().len(), 512);
            let decimal = js.text("1.7976931348623157e308");
            assert_eq!(output(js.invoke(formatter, &[decimal])), value);
            let supplementary = js.formatter(&[
                ("numberingSystem", "mathbold"),
                ("minimumFractionDigits", "100"),
            ]);
            let Value::String(wide) = output(js.invoke(supplementary, &[decimal])) else {
                panic!("missing digit string");
            };
            assert_eq!(js.heap.string(wide).unwrap().len(), 921);
            let record = output(js.call(Method::ResolvedOptions, formatter, &[]));
            assert_eq!(
                js.get(record, "minimumFractionDigits"),
                Value::Number(100.0)
            );
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Plural reflection omits inactive options and returns an independent
/// category array with each ordered property table.
#[test]
fn plural_reflection() {
    let mut js = Realm::new();
    let rules = PluralOptions {
        kind: PluralKind::Ordinal,
        ..PluralOptions::default()
    };
    let a = ready(jillclimb_number_resolved::plural(
        &Local,
        &mut js.budget,
        &mut js.heap,
        rules,
    ))
    .unwrap();
    let b = ready(jillclimb_number_resolved::plural(
        &Local,
        &mut js.budget,
        &mut js.heap,
        rules,
    ))
    .unwrap();
    assert_ne!(a, b);
    assert_eq!(
        js.fields(a),
        [
            "locale",
            "type",
            "notation",
            "minimumIntegerDigits",
            "minimumFractionDigits",
            "maximumFractionDigits",
            "pluralCategories",
            "roundingIncrement",
            "roundingMode",
            "roundingPriority",
            "trailingZeroDisplay",
        ]
    );
    let categories = js.get(a, "pluralCategories");
    assert_ne!(categories, js.get(b, "pluralCategories"));
    assert_eq!(js.get(categories, "length"), Value::Number(4.0));
    for (i, category) in ["one", "two", "few", "other"].into_iter().enumerate() {
        assert_eq!(js.get(categories, &i.to_string()), js.text(category));
    }
}

/// An options getter may release the argument row, but legacy chaining
/// must install the formatter only on the receiver that started the call.
#[test]
fn options_keep_the_chain_receiver() {
    let mut js = Realm::new();
    let proto = js.heap.intrinsic(Intrinsic::NumberFormatPrototype).unwrap();
    let getter = js.heap.intrinsic(Intrinsic::NumberFormat).unwrap();
    ready(js.heap.reserve(&Local, &mut js.budget, 5, 5)).unwrap();
    let mut object = |parent| {
        js.heap
            .create_object(&Local, &mut js.budget, ObjectKind::Ordinary, parent)
            .unwrap()
    };
    let original = Value::Object(object(Some(proto)));
    let other = Value::Object(object(Some(proto)));
    let options = object(None);
    let key = js.heap.intern_str(&Local, &mut js.budget, "style").unwrap();
    assert!(
        js.heap
            .define(
                &Local,
                &mut js.budget,
                options,
                PropertyKey::String(key),
                Partial {
                    change: Change::Getter(Some(getter)),
                    ..Partial::default()
                }
            )
            .unwrap()
    );
    let call = Call {
        receiver: original,
        new_target: None,
        args: &[Value::Undefined, Value::Object(options)],
    };
    let step = ready(jillclimb_number_format_call::begin(
        &Local,
        &mut js.budget,
        &mut js.heap,
        &mut js.integers,
        Method::Constructor,
        call,
    ))
    .unwrap();
    let CallStep::Call { resume, .. } = step else {
        panic!("{step:?}")
    };
    let result = ready(jillclimb_number_format_call::resume(
        &Local,
        &mut js.budget,
        &mut js.heap,
        &mut js.integers,
        resume,
        Ok(Value::Undefined),
    ))
    .unwrap();
    assert_eq!(complete(result), BuiltinStep::Return(original));
    assert!(matches!(
        js.call(Method::ResolvedOptions, original, &[]),
        BuiltinStep::Return(Value::Object(_))
    ));
    assert_eq!(
        js.call(Method::ResolvedOptions, other, &[]),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// A locale getter or range conversion must return to the integer table
/// whose receiver or first endpoint survived the call.
#[test]
fn retained_integers() {
    let mut js = Realm::new();
    let mut other = BigInts::new();
    let original = ready(js.integers.intern_i128(&Local, &mut js.budget, 12)).unwrap();
    let rival = ready(other.intern_i128(&Local, &mut js.budget, 37)).unwrap();
    assert_eq!(original.index(), rival.index());
    assert_ne!(original, rival);
    let value = Value::BigInt(original);
    let formatter = js.formatter(&[]);
    let getter = js.heap.intrinsic(Intrinsic::NumberFormat).unwrap();
    ready(js.heap.reserve(&Local, &mut js.budget, 3, 5)).unwrap();
    let options = js
        .heap
        .create_object(&Local, &mut js.budget, ObjectKind::Ordinary, None)
        .unwrap();
    let key = js.heap.intern_str(&Local, &mut js.budget, "style").unwrap();
    assert!(
        js.heap
            .define(
                &Local,
                &mut js.budget,
                options,
                PropertyKey::String(key),
                Partial {
                    change: Change::Getter(Some(getter)),
                    ..Partial::default()
                }
            )
            .unwrap()
    );
    js.set(Value::Object(options), "valueOf", Value::Object(getter));
    let locale = ready(jillclimb_number_format_call::locale(
        &Local,
        &mut js.budget,
        &mut js.heap,
        &mut js.integers,
        value,
        Call {
            receiver: value,
            new_target: None,
            args: &[Value::Undefined, Value::Object(options)],
        },
    ))
    .unwrap();
    let range = ready(jillclimb_number_format_call::begin(
        &Local,
        &mut js.budget,
        &mut js.heap,
        &mut js.integers,
        Method::FormatRange,
        Call {
            receiver: formatter,
            new_target: None,
            args: &[value, Value::Object(options)],
        },
    ))
    .unwrap();
    // A guest callback may grow the original table before returning.
    ready(js.integers.intern_i128(&Local, &mut js.budget, i128::MAX)).unwrap();
    for (step, reply, expected) in [
        (locale, Value::Undefined, "12"),
        (range, Value::Number(43.0), "12–43"),
    ] {
        let CallStep::Call { resume, .. } = step else {
            panic!("{step:?}")
        };
        let fuel = js.budget.used(jillclimb_policy::Resource::Fuel);
        let slots = js.heap.slot_count().unwrap();
        let bytes = js.budget.used(jillclimb_policy::Resource::MemoryBytes);
        for result in [Ok(reply), Err(Value::Null)] {
            let mixed = ready(jillclimb_number_format_call::resume(
                &Local,
                &mut js.budget,
                &mut js.heap,
                &mut other,
                resume,
                result,
            ));
            assert!(matches!(mixed, Err(Fault::InvalidState)), "{mixed:?}");
            assert_eq!(js.budget.used(jillclimb_policy::Resource::Fuel), fuel);
            assert_eq!(js.heap.slot_count().unwrap(), slots);
            assert_eq!(
                js.budget.used(jillclimb_policy::Resource::MemoryBytes),
                bytes
            );
        }
        let result = ready(jillclimb_number_format_call::resume(
            &Local,
            &mut js.budget,
            &mut js.heap,
            &mut js.integers,
            resume,
            Ok(reply),
        ))
        .unwrap();
        assert_eq!(output(complete(result)), js.text(expected));
    }
}
