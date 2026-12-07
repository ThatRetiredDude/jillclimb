#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_intrinsic::{Builtin, Intrinsic, ObjectMethod, UriMethod, WellKnownSymbol};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_property::Partial;
use jillclimb_uri_builtin::{begin, call, resume};
use jillclimb_value::{BigIntId, PropertyKey, Value};

fn frame(args: &[Value]) -> Call<'_> {
    Call {
        receiver: Value::Null,
        new_target: None,
        args,
    }
}

fn string(heap: &mut Heap<Local>, budget: &mut Budget, text: &[u16]) -> Value {
    ready(heap.reserve(&Local, budget, 1, text.len())).unwrap();
    Value::String(heap.intern(&Local, budget, text).unwrap())
}

/// Ignore the receiver and extra arguments. The default is the primitive
/// undefined, and numeric spellings use ECMAScript decimal notation.
#[test]
fn argument_conversion() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    for (args, method, expected) in [
        (&[][..], UriMethod::DecodeUri, "undefined"),
        (
            &[Value::Number(1e21)],
            UriMethod::EncodeUriComponent,
            "1e%2B21",
        ),
        (
            &[Value::Null, Value::Boolean(true)],
            UriMethod::Unescape,
            "null",
        ),
    ] {
        let result = ready(call(&Local, &mut budget, &mut heap, method, frame(args))).unwrap();
        let BuiltinStep::Return(Value::String(id)) = result else {
            panic!("expected text, got {result:?}")
        };
        assert!(
            heap.string(id)
                .unwrap()
                .iter()
                .copied()
                .eq(expected.encode_utf16())
        );
    }
}

/// Malformed inputs and symbol conversion return different guest errors.
/// Neither error requires allocating a result buffer.
#[test]
fn guest_errors() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let surrogate = string(&mut heap, &mut budget, &[65, 0xd800]);
    let malformed = string(&mut heap, &mut budget, &[65, 37]);
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let symbol = Value::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
    let bytes = budget.used(Resource::MemoryBytes);
    for (value, method, error) in [
        (surrogate, UriMethod::EncodeUri, ErrorKind::Uri),
        (malformed, UriMethod::DecodeUriComponent, ErrorKind::Uri),
        (symbol, UriMethod::Escape, ErrorKind::Type),
    ] {
        let result = ready(call(
            &Local,
            &mut budget,
            &mut heap,
            method,
            frame(&[value]),
        ))
        .unwrap();
        assert_eq!(result, BuiltinStep::Error(error));
        assert_eq!(budget.used(Resource::MemoryBytes), bytes);
    }
}

/// The original operation survives a guest hook. Conversion receives
/// the string hint and a guest throw takes precedence over URI decoding.
#[test]
fn guest_conversion() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
    ready(heap.reserve(&Local, &mut budget, roots + 8, 64)).unwrap();
    heap.initialize_roots(&Local, &mut budget).unwrap();
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    heap.install_symbol(WellKnownSymbol::ToPrimitive, symbol)
        .unwrap();
    let object = heap
        .create_object(&Local, &mut budget, ObjectKind::Ordinary, None)
        .unwrap();
    let function = ObjectKind::Builtin(Builtin::Object(ObjectMethod::ValueOf));
    let hook = heap
        .create_object(&Local, &mut budget, function, None)
        .unwrap();
    assert!(
        heap.define(
            &Local,
            &mut budget,
            object,
            PropertyKey::Symbol(symbol),
            Partial::value(Value::Object(hook)),
        )
        .unwrap()
    );
    let encoded = string(&mut heap, &mut budget, &b"%2f".map(u16::from));
    let slash = string(&mut heap, &mut budget, &[47]);
    let invalid = string(&mut heap, &mut budget, &[37]);
    let input = [Value::Object(object)];
    for (method, result, expected) in [
        (
            UriMethod::DecodeUri,
            Ok(encoded),
            BuiltinStep::Return(encoded),
        ),
        (
            UriMethod::DecodeUriComponent,
            Ok(encoded),
            BuiltinStep::Return(slash),
        ),
        (
            UriMethod::DecodeUri,
            Ok(invalid),
            BuiltinStep::Error(ErrorKind::Uri),
        ),
        (
            UriMethod::EncodeUri,
            Ok(Value::Symbol(symbol)),
            BuiltinStep::Error(ErrorKind::Type),
        ),
        (
            UriMethod::DecodeUri,
            Err(invalid),
            BuiltinStep::Throw(invalid),
        ),
    ] {
        let step = ready(begin(&Local, &mut budget, &mut heap, method, frame(&input))).unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume: next,
        } = step
        else {
            panic!("expected callback")
        };
        assert_eq!(callee, hook);
        assert_eq!(receiver, Value::Object(object));
        let [Value::String(hint)] = args.as_ref() else {
            panic!("expected one hint")
        };
        assert_eq!(heap.string(*hint).unwrap(), &b"string".map(u16::from));
        let step = ready(resume(&Local, &mut budget, &mut heap, next, result)).unwrap();
        let CallStep::Complete(result) = step else {
            panic!("expected completion")
        };
        assert_eq!(result, expected);
    }
}

/// All six globals request the realm's original integer formatter.
/// Minus signs and decimal digits survive every transformation unchanged.
#[test]
fn integer_inputs() {
    let mut budget = Budget::new(&Policy::default());
    let mut heap = ready(jillclimb_bootstrap::initialize(&Local, &mut budget)).unwrap();
    let formatter = heap.intrinsic(Intrinsic::BigIntToString).unwrap();
    let decimal = string(&mut heap, &mut budget, &b"-9007199254740993".map(u16::from));
    let input = [Value::BigInt(BigIntId::new(1))];
    for method in [
        UriMethod::EncodeUri,
        UriMethod::EncodeUriComponent,
        UriMethod::DecodeUri,
        UriMethod::DecodeUriComponent,
        UriMethod::Escape,
        UriMethod::Unescape,
    ] {
        let step = ready(begin(&Local, &mut budget, &mut heap, method, frame(&input))).unwrap();
        let CallStep::Call {
            callee,
            receiver,
            args,
            resume: next,
        } = step
        else {
            panic!("expected integer formatter")
        };
        assert_eq!(callee, formatter);
        assert_eq!([receiver], input);
        assert!(args.as_ref().is_empty());
        let step = ready(resume(&Local, &mut budget, &mut heap, next, Ok(decimal))).unwrap();
        assert!(matches!(step, CallStep::Complete(BuiltinStep::Return(text)) if text == decimal));
    }
}

/// Every fuel cutoff, including in the writer and interning steps,
/// must leave the transformed string unpublished.
#[test]
fn fuel_cutoffs() {
    let mut policy = Policy::permissive();
    let mut first = Budget::new(&policy);
    let mut heap = Heap::new();
    let input = string(&mut heap, &mut first, &[0xd800, 0xdc00]);
    let start = first.used(Resource::Fuel);
    let result = ready(call(
        &Local,
        &mut first,
        &mut heap,
        UriMethod::EncodeUri,
        frame(&[input]),
    ))
    .unwrap();
    let BuiltinStep::Return(Value::String(output)) = result else {
        panic!("expected URI")
    };
    let expected = heap.string(output).unwrap();
    assert!(expected.iter().copied().eq("%F0%90%80%80".encode_utf16()));
    let exact = first.used(Resource::Fuel);
    for fuel in start..=exact {
        policy.set(Resource::Fuel, Limit::Finite(fuel));
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let input = string(&mut heap, &mut budget, &[0xd800, 0xdc00]);
        let result = ready(call(
            &Local,
            &mut budget,
            &mut heap,
            UriMethod::EncodeUri,
            frame(&[input]),
        ));
        if fuel == exact {
            assert_eq!(result.unwrap(), BuiltinStep::Return(Value::String(output)));
        } else {
            assert!(matches!(result, Err(Fault::Exhausted(Resource::Fuel))));
            assert!(matches!(heap.string(output), Err(Fault::InvalidState)));
        }
    }
}

/// An unchanged string or a single UTF-16 unit needs no spare heap
/// capacity. Even at the memory boundary every escape must be validated.
#[test]
fn full_heap() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        for (method, input, output) in [
            (UriMethod::EncodeUri, ";?:#", Some(";?:#")),
            (UriMethod::EncodeUriComponent, "a-Z", Some("a-Z")),
            (UriMethod::DecodeUri, "%2f%3F", Some("%2f%3F")),
            (UriMethod::DecodeUriComponent, "é🌱", Some("é🌱")),
            (UriMethod::Escape, "@./", Some("@./")),
            (UriMethod::Unescape, "%u00gF", Some("%u00gF")),
            (UriMethod::DecodeUri, "%C3%A9", Some("é")),
            (UriMethod::DecodeUriComponent, "%2f", Some("/")),
            (UriMethod::Unescape, "%uF900", Some("\u{f900}")),
            (UriMethod::DecodeUri, "%2f%3F%", None),
            (UriMethod::DecodeUriComponent, "%2f%ff", None),
        ] {
            let units: Vec<_> = input.encode_utf16().collect();
            let bytes = size_of::<jillclimb_heap::HeapSlot>() + size_of_val(units.as_slice());
            policy.set(Resource::MemoryBytes, Limit::Finite(bytes));
            let mut budget = Budget::new(&policy);
            let mut heap = Heap::new();
            let arg = string(&mut heap, &mut budget, &units);
            let result =
                ready(call(&Local, &mut budget, &mut heap, method, frame(&[arg]))).unwrap();
            if let Some(expected) = output {
                let BuiltinStep::Return(Value::String(id)) = result else {
                    panic!("unexpected {result:?}");
                };
                assert!(
                    heap.string(id)
                        .unwrap()
                        .iter()
                        .copied()
                        .eq(expected.encode_utf16())
                );
            } else {
                assert_eq!(result, BuiltinStep::Error(ErrorKind::Uri));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        }
    }
}

/// Direct calls cannot invoke guest conversion. Even resumable calls
/// must reject a callable of the wrong kind in the integer formatter slot.
#[test]
fn formatter_admission() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut budget = Budget::new(&policy);
        let mut heap = Heap::new();
        let roots = Intrinsic::ALL.len() + WellKnownSymbol::ALL.len();
        ready(heap.reserve(&Local, &mut budget, roots + 1, 0)).unwrap();
        heap.initialize_roots(&Local, &mut budget).unwrap();
        let kind = ObjectKind::Builtin(Builtin::Object(ObjectMethod::Constructor));
        let other = heap.create_object(&Local, &mut budget, kind, None).unwrap();
        heap.install_intrinsic(Intrinsic::BigIntToString, other)
            .unwrap();
        let integer = Value::BigInt(BigIntId::new(1));
        let method = UriMethod::DecodeUri;
        let slots = heap.slot_count().unwrap();
        let memory = budget.used(Resource::MemoryBytes);
        for value in [integer, Value::Object(other)] {
            let input = [value];
            let mut args = frame(&input);
            assert!(matches!(
                ready(call(&Local, &mut budget, &mut heap, method, args)),
                Err(Fault::Unsupported)
            ));
            args.new_target = Some(other);
            assert_eq!(
                ready(call(&Local, &mut budget, &mut heap, method, args)).unwrap(),
                BuiltinStep::Error(ErrorKind::Type)
            );
        }
        assert!(matches!(
            ready(begin(
                &Local,
                &mut budget,
                &mut heap,
                method,
                frame(&[integer])
            )),
            Err(Fault::InvalidState)
        ));
        assert_eq!(heap.slot_count().unwrap(), slots);
        assert_eq!(budget.used(Resource::MemoryBytes), memory);
    }
}
