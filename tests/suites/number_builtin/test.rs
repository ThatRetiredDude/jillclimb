//! Number built-ins invoked with live realm values.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::collections::TryReserveError;

use jillclimb_bigint_store::BigInts;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind, OwnedHeap};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, NumberMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, OwnedBudget, Policy, Resource};
use jillclimb_property::{Change, Partial};
use jillclimb_value::{BigIntId, PropertyKey, Value};

struct Realm {
    heap: OwnedHeap<Local>,
    budget: OwnedBudget,
}

impl Realm {
    fn new(policy: &Policy) -> Self {
        Self {
            heap: Heap::new(),
            budget: Budget::new(policy),
        }
    }

    fn invoke(
        &mut self,
        method: NumberMethod,
        call: Call<'_>,
    ) -> Result<BuiltinStep, Fault<TryReserveError>> {
        ready(jillclimb_number_builtin::call(
            &Local,
            &mut self.budget,
            &mut self.heap,
            method,
            call,
        ))
    }

    fn call(&mut self, method: NumberMethod, receiver: Value, args: &[Value]) -> BuiltinStep {
        self.invoke(
            method,
            Call {
                receiver,
                new_target: None,
                args,
            },
        )
        .unwrap()
    }

    fn text(&mut self, text: &str) -> Value {
        ready(self.heap.reserve(&Local, &mut self.budget, 1, text.len())).unwrap();
        Value::String(
            self.heap
                .intern_str(&Local, &mut self.budget, text)
                .unwrap(),
        )
    }
}

fn number(step: BuiltinStep) -> f64 {
    let BuiltinStep::Return(Value::Number(n)) = step else {
        panic!("{step:?}")
    };
    n
}

/// Calling Number converts the first argument. Constructing it preserves
/// the number's sign in a fresh boxed object with the realm's prototype.
#[test]
fn constructor() {
    let mut realm = Realm::new(&Policy::default());
    let call_number = NumberMethod::Constructor;
    assert_eq!(
        number(realm.call(call_number, Value::Null, &[])).to_bits(),
        0
    );
    assert!(number(realm.call(call_number, Value::Null, &[Value::Undefined])).is_nan());
    assert_eq!(
        number(realm.call(call_number, Value::Null, &[Value::Boolean(true)])),
        1.0
    );
    let zero = Value::BigInt(BigIntId::ZERO);
    assert_eq!(
        number(realm.call(call_number, Value::Null, &[zero])).to_bits(),
        0
    );
    assert_eq!(
        realm.call(NumberMethod::GlobalIsFinite, Value::Null, &[zero]),
        BuiltinStep::Error(ErrorKind::Type)
    );

    let count = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len() + 2;
    ready(realm.heap.reserve(&Local, &mut realm.budget, count, 0)).unwrap();
    realm
        .heap
        .initialize_roots(&Local, &mut realm.budget)
        .unwrap();
    let prototype = realm
        .heap
        .create_object(&Local, &mut realm.budget, ObjectKind::Number(0.0), None)
        .unwrap();
    realm
        .heap
        .install_intrinsic(Intrinsic::NumberPrototype, prototype)
        .unwrap();
    let kind = ObjectKind::Builtin(Builtin::Number(call_number));
    let target = realm
        .heap
        .create_object(&Local, &mut realm.budget, kind, None)
        .unwrap();
    realm
        .heap
        .install_intrinsic(Intrinsic::Number, target)
        .unwrap();
    let input = realm.text("-0");
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &[input],
    };
    let BuiltinStep::Return(boxed @ Value::Object(id)) = realm.invoke(call_number, call).unwrap()
    else {
        panic!("Number should construct an object")
    };
    assert_eq!(realm.heap.prototype(id).unwrap(), Some(prototype));
    assert_ne!(id, prototype);
    assert_eq!(
        number(realm.call(NumberMethod::ValueOf, boxed, &[])).to_bits(),
        (-0.0_f64).to_bits()
    );
    assert_eq!(
        realm.call(NumberMethod::IsFinite, Value::Null, &[boxed]),
        BuiltinStep::Return(Value::Boolean(false))
    );
    assert_eq!(
        realm.invoke(NumberMethod::IsNaN, call).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// Numeric conversion precedes the inherited prototype getter. Construction
/// keeps the rounded value across suspension and publishes only on success.
#[test]
fn constructor_getter() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let mut integers = BigInts::new();
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    ready(heap.reserve(&Local, &mut budget, roots + 12, 9)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let default = heap
        .create_object(&Local, &mut budget, ObjectKind::Number(0.0), None)
        .unwrap();
    heap.install_intrinsic(Intrinsic::NumberPrototype, default)
        .unwrap();
    let parent = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let method = NumberMethod::Constructor;
    let function = ObjectKind::Builtin(Builtin::Number(method));
    let target = heap
        .create_object(&Local, &mut budget, function, Some(parent))
        .unwrap();
    let getter = heap
        .create_object(&Local, &mut budget, function, None)
        .unwrap();
    let key = heap.intern_str(&Local, &mut budget, "prototype").unwrap();
    let property = Partial {
        change: Change::Getter(Some(getter)),
        ..Partial::default()
    };
    assert!(
        heap.define(
            &Local,
            &mut budget,
            parent,
            PropertyKey::String(key),
            property
        )
        .unwrap()
    );
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    let integer =
        ready(integers.intern64(&Local, &mut budget, 9_007_199_254_740_995, false)).unwrap();
    let call = Call {
        receiver: Value::Undefined,
        new_target: Some(target),
        args: &[Value::Symbol(symbol)],
    };
    let count = heap.slot_count().unwrap();
    let result = ready(jillclimb_number_builtin::begin(
        &Local,
        &mut budget,
        &mut heap,
        &mut integers,
        method,
        call,
    ))
    .unwrap();
    assert!(matches!(
        result,
        CallStep::Complete(BuiltinStep::Error(ErrorKind::Type))
    ));
    let call = Call {
        args: &[Value::BigInt(integer)],
        ..call
    };
    let result = ready(jillclimb_number_builtin::begin(
        &Local,
        &mut budget,
        &mut heap,
        &mut integers,
        method,
        call,
    ))
    .unwrap();
    let CallStep::Call {
        callee,
        receiver,
        args,
        resume,
    } = result
    else {
        panic!("{result:?}")
    };
    assert_eq!(callee, getter);
    assert_eq!(receiver, Value::Object(target));
    assert!(args.as_ref().is_empty());
    // A peer can hold the same IDs but must not receive this boxed number.
    let mut peer = Realm::new(&Policy::default());
    ready(peer.heap.reserve(&Local, &mut peer.budget, roots + 12, 9)).unwrap();
    peer.heap
        .initialize_roots(&Local, &mut peer.budget)
        .unwrap();
    peer.heap
        .create_object(&Local, &mut peer.budget, ObjectKind::Number(0.0), None)
        .unwrap();
    let proto = peer
        .heap
        .create_object(&Local, &mut peer.budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert_eq!(
        target,
        peer.heap
            .create_object(&Local, &mut peer.budget, function, Some(proto))
            .unwrap()
    );
    let mut other = BigInts::new();
    let rival = ready(other.intern_i128(&Local, &mut peer.budget, 37)).unwrap();
    assert_eq!(integer.index(), rival.index());
    assert_ne!(integer, rival);
    let slots = peer.heap.slot_count().unwrap();
    let fuel = peer.budget.used(Resource::Fuel);
    let mixed = ready(jillclimb_number_builtin::resume(
        &Local,
        &mut peer.budget,
        &mut peer.heap,
        &mut other,
        resume,
        Ok(Value::Object(proto)),
    ));
    assert!(matches!(mixed, Err(Fault::InvalidState)), "{mixed:?}");
    assert_eq!(peer.heap.slot_count().unwrap(), slots);
    assert_eq!(peer.budget.used(Resource::Fuel), fuel);

    // An unrelated integer store cannot provide the number at entry either.
    let before = budget.used(Resource::Fuel);
    let mixed = ready(jillclimb_number_builtin::begin(
        &Local,
        &mut budget,
        &mut heap,
        &mut other,
        method,
        Call {
            new_target: None,
            ..call
        },
    ));
    assert!(matches!(mixed, Err(Fault::InvalidState)), "{mixed:?}");
    assert_eq!(budget.used(Resource::Fuel), before);
    let mut finish = |heap: &mut Heap<Local>, budget: &mut Budget, result| {
        ready(jillclimb_number_builtin::resume(
            &Local,
            budget,
            heap,
            &mut integers,
            resume,
            result,
        ))
        .unwrap()
    };
    let result = finish(&mut heap, &mut budget, Err(Value::Boolean(true)));
    assert!(matches!(
        result,
        CallStep::Complete(BuiltinStep::Throw(Value::Boolean(true)))
    ));
    assert_eq!(heap.slot_count().unwrap(), count);
    for (value, expected) in [(Value::Null, default), (Value::Object(parent), parent)] {
        let result = finish(&mut heap, &mut budget, Ok(value));
        let CallStep::Complete(BuiltinStep::Return(Value::Object(boxed))) = result else {
            panic!("{result:?}")
        };
        assert_eq!(heap.prototype(boxed).unwrap(), Some(expected));
        let ObjectKind::Number(number) = heap.kind(boxed).unwrap() else {
            panic!("missing NumberData")
        };
        assert_eq!(number, 9_007_199_254_740_996.0);
    }
}

/// Nondecimal parsing consumes the canonical decimal digits, with no
/// intermediate heap entries or outstanding scratch reservations.
#[test]
fn parse_integer_text() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let mut integers = BigInts::new();
    let id =
        ready(integers.intern64(&Local, &mut budget, (-123_i64).cast_unsigned(), true)).unwrap();
    let before = budget.used(Resource::MemoryBytes);
    for (radix, expected) in [(2.0, -1.0), (3.0, -5.0), (16.0, -291.0), (0.0, -123.0)] {
        let call = Call {
            receiver: Value::Undefined,
            new_target: None,
            args: &[Value::BigInt(id), Value::Number(radix)],
        };
        let result = ready(jillclimb_number_builtin::begin(
            &Local,
            &mut budget,
            &mut heap,
            &mut integers,
            NumberMethod::ParseInt,
            call,
        ))
        .unwrap();
        let CallStep::Complete(result) = result else {
            panic!("{result:?}")
        };
        assert_eq!(number(result), expected);
        assert_eq!(heap.slot_count().unwrap(), 0);
        assert_eq!(budget.used(Resource::MemoryBytes), before);
    }
}

/// Static predicates do not coerce, while the global forms perform
/// `ToNumber`. Signed zeros and the safe-integer endpoints are integers.
#[test]
fn predicates() {
    let mut realm = Realm::new(&Policy::default());
    let text = realm.text("0x2a");
    let invalid = realm.text("x");
    for (method, argument, expected) in [
        (NumberMethod::IsFinite, text, false),
        (NumberMethod::GlobalIsFinite, text, true),
        (NumberMethod::GlobalIsNaN, invalid, true),
        (NumberMethod::IsNaN, invalid, false),
        (NumberMethod::IsNaN, Value::Number(f64::NAN), true),
        (NumberMethod::IsInteger, Value::Number(-0.0), true),
        (NumberMethod::IsInteger, Value::Number(f64::MAX), true),
        (NumberMethod::IsInteger, Value::Number(f64::INFINITY), false),
        (
            NumberMethod::IsInteger,
            Value::Number(f64::from_bits(1)),
            false,
        ),
        (
            NumberMethod::IsSafeInteger,
            Value::Number(-9_007_199_254_740_991.0),
            true,
        ),
        (
            NumberMethod::IsSafeInteger,
            Value::Number(9_007_199_254_740_992.0),
            false,
        ),
    ] {
        assert_eq!(
            realm.call(method, Value::Null, &[argument]),
            BuiltinStep::Return(Value::Boolean(expected))
        );
    }
}

/// Parsing uses the string form of non-strings. `parseInt` applies signed
/// 32-bit wrapping to the radix and consumes only a valid prefix.
#[test]
fn parsers() {
    let mut realm = Realm::new(&Policy::default());
    let text = realm.text("  -0xfz");
    assert_eq!(
        number(realm.call(
            NumberMethod::ParseInt,
            Value::Null,
            &[text, Value::Number(4_294_967_312.0)]
        )),
        -15.0
    );
    assert_eq!(
        number(realm.call(NumberMethod::ParseFloat, Value::Null, &[text])).to_bits(),
        (-0.0_f64).to_bits()
    );
    assert_eq!(
        number(realm.call(
            NumberMethod::ParseFloat,
            Value::Null,
            &[Value::Number(-0.0)]
        ))
        .to_bits(),
        0
    );
    assert_eq!(
        number(realm.call(NumberMethod::ParseInt, Value::Null, &[Value::Number(1e21)])),
        1.0
    );
}

/// Format methods validate their receiver before coercing arguments.
/// Non-finite values still require argument conversion in all methods.
#[test]
fn prototype_methods() {
    let mut realm = Realm::new(&Policy::default());
    let count = realm.text("1");
    for (method, value, argument, expected) in [
        (NumberMethod::ToFixed, 1.25, count, "1.3"),
        (NumberMethod::ToPrecision, 1.25, Value::Undefined, "1.25"),
        (NumberMethod::ToExponential, 1.25, Value::Null, "1e+0"),
        (
            NumberMethod::ToString,
            -255.875,
            Value::Number(16.5),
            "-ff.e",
        ),
        (
            NumberMethod::ToPrecision,
            f64::INFINITY,
            Value::Number(0.0),
            "Infinity",
        ),
    ] {
        let actual = realm.call(method, Value::Number(value), &[argument]);
        assert_eq!(actual, BuiltinStep::Return(realm.text(expected)));
    }
    ready(realm.heap.reserve(&Local, &mut realm.budget, 2, 0)).unwrap();
    let symbol = Value::Symbol(
        realm
            .heap
            .create_symbol(&Local, &mut realm.budget, None)
            .unwrap(),
    );
    let object = Value::Object(
        realm
            .heap
            .create_object(&Local, &mut realm.budget, ObjectKind::Ordinary, None)
            .unwrap(),
    );
    for (method, receiver, argument, error) in [
        (
            NumberMethod::ToFixed,
            Value::Number(f64::NAN),
            Value::Number(101.0),
            ErrorKind::Range,
        ),
        (
            NumberMethod::ToString,
            Value::Number(f64::NAN),
            Value::Null,
            ErrorKind::Range,
        ),
        (
            NumberMethod::ToPrecision,
            Value::Number(f64::INFINITY),
            symbol,
            ErrorKind::Type,
        ),
        (NumberMethod::ToString, Value::Null, object, ErrorKind::Type),
        (NumberMethod::ValueOf, object, Value::Null, ErrorKind::Type),
    ] {
        assert_eq!(
            realm.call(method, receiver, &[argument]),
            BuiltinStep::Error(error)
        );
    }
}

fn scan(limit: Limit) -> (usize, Result<BuiltinStep, Fault<TryReserveError>>) {
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, limit);
    let mut realm = Realm::new(&policy);
    let text = realm.text("123456789");
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[text],
    };
    let result = realm.invoke(NumberMethod::ParseInt, call);
    (realm.budget.used(Resource::Fuel), result)
}

/// Running out of fuel on the last scanned digit is a terminal fault.
#[test]
fn fuel_boundary() {
    let (fuel, result) = scan(Limit::Unlimited);
    assert_eq!(number(result.unwrap()), 123_456_789.0);
    assert_eq!(number(scan(Limit::Finite(fuel)).1.unwrap()), 123_456_789.0);
    assert_eq!(
        scan(Limit::Finite(fuel - 1)).1,
        Err(Fault::Exhausted(Resource::Fuel))
    );
}

/// A primitive parse needs no temporary guest string. Returning a new
/// guest string still requires capacity under the realm memory policy.
#[test]
fn zero_storage() {
    let mut policy = Policy::permissive();
    policy.set(Resource::MemoryBytes, Limit::Finite(0));
    let mut realm = Realm::new(&policy);
    let value = Value::Number(1e21);
    assert_eq!(
        number(realm.call(NumberMethod::ParseInt, Value::Null, &[value])),
        1.0
    );
    let call = Call {
        receiver: value,
        new_target: None,
        args: &[],
    };
    assert_eq!(
        realm.invoke(NumberMethod::ToString, call),
        Err(Fault::Exhausted(Resource::MemoryBytes))
    );
    assert_eq!(realm.budget.used(Resource::MemoryBytes), 0);
}

/// Locale validation follows receiver validation and precedes options.
/// The English default groups digits and preserves negative zero.
#[test]
fn locale_strings() {
    let mut realm = Realm::new(&Policy::default());
    let method = NumberMethod::ToLocaleString;
    for (number, expected) in [
        (-0.0, "-0"),
        (12_345.678_5, "12,345.679"),
        (f64::NEG_INFINITY, "-∞"),
    ] {
        let value = realm.call(method, Value::Number(number), &[]);
        assert_eq!(value, BuiltinStep::Return(realm.text(expected)));
    }
    let invalid = realm.text("en_US");
    assert_eq!(
        realm.call(method, Value::Null, &[invalid]),
        BuiltinStep::Error(ErrorKind::Type)
    );
    assert_eq!(
        realm.call(method, Value::Number(0.0), &[invalid, Value::Null]),
        BuiltinStep::Error(ErrorKind::Range)
    );
    assert_eq!(
        realm.call(method, Value::Number(0.0), &[Value::Undefined, Value::Null]),
        BuiltinStep::Error(ErrorKind::Type)
    );
}

/// The radix hook cannot change the spelling of a `BigInt` that `parseInt`
/// already converted. A different table can share the heap's payer.
#[test]
fn parse_retained_integer() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    ready(heap.reserve(
        &Local,
        &mut budget,
        roots + 7,
        WellKnownSymbol::ToPrimitive.description().len(),
    ))
    .unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let key = heap
        .create_well_known(&Local, &mut budget, WellKnownSymbol::ToPrimitive)
        .unwrap();
    let hook = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Builtin(Builtin::Number(NumberMethod::ValueOf)),
            None,
        )
        .unwrap();
    let arg = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            arg,
            PropertyKey::Symbol(key),
            Partial::value(Value::Object(hook))
        )
        .unwrap()
    );
    let mut table = BigInts::new();
    let mut peer = BigInts::new();
    let id = ready(table.intern_i128(&Local, &mut budget, 123)).unwrap();
    let rival = ready(peer.intern_i128(&Local, &mut budget, 37)).unwrap();
    assert_eq!(id.index(), rival.index());
    assert_ne!(id, rival);
    let call = Call {
        receiver: Value::Undefined,
        new_target: None,
        args: &[Value::BigInt(id), Value::Object(arg)],
    };
    let step = ready(jillclimb_number_builtin::begin(
        &Local,
        &mut budget,
        &mut heap,
        &mut table,
        NumberMethod::ParseInt,
        call,
    ))
    .unwrap();
    let CallStep::Call { resume, .. } = step else {
        panic!("{step:?}");
    };
    let value = Ok(Value::Number(10.0));
    let fuel = budget.used(Resource::Fuel);
    let wrong = ready(jillclimb_number_builtin::resume(
        &Local,
        &mut budget,
        &mut heap,
        &mut peer,
        resume,
        value,
    ));
    assert!(matches!(wrong, Err(Fault::InvalidState)), "{wrong:?}");
    assert_eq!(budget.used(Resource::Fuel), fuel);
    let result = ready(jillclimb_number_builtin::resume(
        &Local,
        &mut budget,
        &mut heap,
        &mut table,
        resume,
        value,
    ))
    .unwrap();
    assert!(matches!(
        result,
        CallStep::Complete(BuiltinStep::Return(Value::Number(123.0)))
    ));
}
