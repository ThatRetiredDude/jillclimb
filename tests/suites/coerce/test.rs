#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_coerce::{
    Text, ascii_string, to_boolean, to_number, to_number_in, to_property_key, to_string,
};
use jillclimb_heap::Heap;
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_value::{BigIntId, ObjectId, PropertyKey, StringId, SymbolId, Value};

/// Inline text, allocated text and property keys must agree, including
/// the sign of zero, NaN and the longest decimal form.
#[test]
fn spelling() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    for (value, expected) in [
        (Value::Undefined, "undefined"),
        (Value::Null, "null"),
        (Value::Boolean(true), "true"),
        (Value::Boolean(false), "false"),
        (Value::Number(-0.0), "0"),
        (Value::BigInt(BigIntId::ZERO), "0"),
        (Value::Number(f64::NAN), "NaN"),
        (Value::Number(f64::INFINITY), "Infinity"),
        (
            Value::Number(-1.234_567_890_123_456_7e-6),
            "-0.0000012345678901234567",
        ),
        (Value::Number(1e21), "1e+21"),
    ] {
        let inline = Text::new::<()>(value).unwrap().unwrap();
        let id = ready(to_string(&Local, &mut budget, &mut heap, value))
            .unwrap()
            .unwrap();
        let expected: Vec<u16> = expected.encode_utf16().collect();
        assert_eq!(
            inline.units::<()>(heap.strings().unwrap()).unwrap(),
            expected
        );
        assert_eq!(heap.string(id).unwrap(), expected);
        assert_eq!(
            ready(to_property_key(&Local, &mut budget, &mut heap, value)).unwrap(),
            PropertyKey::String(id)
        );
    }
}

/// Symbol keys preserve identity. A Symbol or `BigInt` never coerces to
/// Number, and a Symbol cannot be implicitly converted to String.
#[test]
fn symbol_and_bigint() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let id = heap.create_symbol(&Local, &mut budget, None).unwrap();
    let symbol = Value::Symbol(id);
    assert_eq!(
        ready(to_property_key(&Local, &mut budget, &mut heap, symbol)).unwrap(),
        PropertyKey::Symbol(id)
    );
    assert_eq!(
        ready(to_string(&Local, &mut budget, &mut heap, symbol)).unwrap(),
        None
    );
    for (value, truth) in [(symbol, true), (Value::BigInt(BigIntId::ZERO), false)] {
        assert_eq!(to_number(&Local, &mut budget, &heap, value).unwrap(), None);
        assert_eq!(to_boolean(&heap, value).unwrap(), truth);
    }
}

/// Subject conversion already completed. Preserve a terminal inconsistency
/// for Symbols and defer objects and nonzero `BigInt` values to the VM.
#[test]
fn converted_subjects() {
    let symbol = Value::Symbol(SymbolId::new(0));
    assert!(matches!(Text::new::<()>(symbol), Ok(None)));
    assert!(matches!(
        Text::converted::<()>(symbol),
        Err(Fault::InvalidState)
    ));
    for pending in [
        Value::Object(ObjectId::new(0)),
        Value::BigInt(jillclimb_value::BigIntSpace::fresh().unwrap().id(1)),
    ] {
        assert!(matches!(
            Text::converted::<()>(pending),
            Err(Fault::Unsupported)
        ));
    }
    let decimal = Text::converted::<()>(Value::Number(-0.0)).unwrap();
    assert_eq!(decimal.inline(), Some([u16::from(b'0')].as_slice()));
}

/// String input preserves identity and lone surrogates. Numeric parsing
/// treats empty text as zero and rejects ill-formed numeric text.
#[test]
fn input_strings() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    for (units, expected) in [
        (&[][..], 0.0_f64),
        (&[45, 48], -0.0),
        (&[0xfeff, 48, 120, 97], 10.0),
        (&[0xd800], f64::NAN),
    ] {
        ready(heap.reserve(&Local, &mut budget, 1, units.len())).unwrap();
        let id = heap.intern(&Local, &mut budget, units).unwrap();
        let value = Value::String(id);
        assert_eq!(
            ready(to_string(&Local, &mut budget, &mut heap, value)).unwrap(),
            Some(id)
        );
        assert_eq!(to_boolean(&heap, value).unwrap(), !units.is_empty());
        let number = to_number_in(&Local, &mut budget, heap.strings().unwrap(), value)
            .unwrap()
            .unwrap();
        assert_eq!(number.to_bits(), expected.to_bits());
    }
    let stale = Value::String(StringId::new(u32::MAX));
    assert!(matches!(to_boolean(&heap, stale), Err(Fault::InvalidState)));
    assert!(matches!(
        ready(to_string(&Local, &mut budget, &mut heap, stale)),
        Err(Fault::InvalidState)
    ));
}

/// A rejected writer leaves no visible prefix. Parsing guest text returns
/// latched terminal exhaustion, never a guest conversion error or value.
#[test]
fn failure_atomicity() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::permissive());
    assert!(matches!(
        ready(ascii_string(&Local, &mut budget, &mut heap, &[65, 66, 255])),
        Err(Fault::InvalidState)
    ));
    assert_eq!(heap.find(&Local, &mut budget, &[65, 66]).unwrap(), None);
    let id = ready(ascii_string(&Local, &mut budget, &mut heap, b"123")).unwrap();
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(1));
    let mut limited = Budget::new(&policy);
    assert!(matches!(
        to_number(&Local, &mut limited, &heap, Value::String(id)),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
    assert!(matches!(
        ready(to_string(&Local, &mut limited, &mut heap, Value::Undefined)),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// Lexical comparison includes lone surrogates and distinguishes
/// proper prefixes. Every position compared consumes fuel.
#[test]
fn compare_code_units() {
    use core::cmp::Ordering;

    let mut limits = Policy::permissive();
    limits.set(Resource::Fuel, Limit::Finite(3));
    let mut budget = Budget::new(&limits);
    assert_eq!(
        jillclimb_coerce::compare_strings(&Local, &mut budget, &[0xd800], &[0xd800, 0xdc00])
            .unwrap(),
        Ordering::Less
    );
    assert_eq!(
        jillclimb_coerce::compare_strings(&Local, &mut budget, &[0xe000], &[0xd800, 0xdc00])
            .unwrap(),
        Ordering::Greater
    );
    assert_eq!(
        jillclimb_coerce::compare_strings(&Local, &mut budget, &[0xdfff], &[0xdfff]).unwrap(),
        Ordering::Equal
    );
    assert!(matches!(
        jillclimb_coerce::compare_strings(&Local, &mut budget, &[0], &[0]),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}
