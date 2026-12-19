#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{BinaryOp, UnaryOp};
use jillclimb_call::{BuiltinStep, ErrorKind};
use jillclimb_expressions::{binary, unary};
use jillclimb_heap::{Heap, ObjectKind};
use jillclimb_heap_test_host::{Local, ready};
use jillclimb_policy::{Budget, Fault, Limit, Policy, Resource};
use jillclimb_value::{BigIntId, Value};

fn string(heap: &mut Heap<Local>, budget: &mut Budget, units: &[u16]) -> Value {
    ready(heap.reserve(&Local, budget, 1, units.len())).unwrap();
    Value::String(heap.intern(&Local, budget, units).unwrap())
}

fn text(heap: &Heap<Local>, step: BuiltinStep) -> &[u16] {
    let BuiltinStep::Return(Value::String(id)) = step else {
        panic!("expected text, got {step:?}")
    };
    heap.string(id).unwrap()
}

/// Addition concatenates when either operand is a string. Numeric
/// operators, loose equality and mixed comparisons parse numeric strings.
#[test]
fn numeric_strings() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let ten = string(&mut heap, &mut budget, &[49, 48]);
    let two = Value::Number(2.0);
    for (a, b, expected) in [(ten, two, [49, 48, 50]), (two, ten, [50, 49, 48])] {
        let result = ready(binary(&Local, &mut budget, &mut heap, BinaryOp::Add, a, b)).unwrap();
        assert_eq!(text(&heap, result), expected);
    }
    for (op, expected) in [
        (BinaryOp::Subtract, Value::Number(8.0)),
        (BinaryOp::Less, Value::Boolean(false)),
        (BinaryOp::GreaterEqual, Value::Boolean(true)),
    ] {
        assert_eq!(
            ready(binary(&Local, &mut budget, &mut heap, op, ten, two)).unwrap(),
            BuiltinStep::Return(expected)
        );
    }
    for (op, expected) in [(BinaryOp::Equal, true), (BinaryOp::StrictEqual, false)] {
        assert_eq!(
            ready(binary(
                &Local,
                &mut budget,
                &mut heap,
                op,
                ten,
                Value::Number(10.0)
            ))
            .unwrap(),
            BuiltinStep::Return(Value::Boolean(expected))
        );
    }
    assert_eq!(
        ready(unary(
            &Local,
            &mut budget,
            &mut heap,
            UnaryOp::Increment,
            ten
        ))
        .unwrap(),
        BuiltinStep::Return(Value::Number(11.0))
    );
}

/// UTF-16 ordering compares code units, including surrogates, before
/// length. Equal prefixes cannot bypass execution fuel.
#[test]
fn code_unit_ordering() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    let astral = string(&mut heap, &mut budget, &[0xd800, 0xdc00]);
    let bmp = string(&mut heap, &mut budget, &[0xe000]);
    let prefix = string(&mut heap, &mut budget, &[0xd800]);
    for (a, b) in [(astral, bmp), (prefix, astral)] {
        let result = ready(binary(&Local, &mut budget, &mut heap, BinaryOp::Less, a, b)).unwrap();
        assert_eq!(result, BuiltinStep::Return(Value::Boolean(true)));
    }
    let mut policy = Policy::permissive();
    policy.set(Resource::Fuel, Limit::Finite(1));
    let mut limited = Budget::new(&policy);
    assert!(matches!(
        ready(binary(
            &Local,
            &mut limited,
            &mut heap,
            BinaryOp::LessEqual,
            astral,
            astral
        )),
        Err(Fault::Exhausted(Resource::Fuel))
    ));
}

/// `typeof` distinguishes callable objects, retains the legacy null
/// result and classifies symbols and big integers without coercion.
#[test]
fn type_names() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
    let function = heap
        .create_object(
            &Local,
            &mut budget,
            ObjectKind::Function {
                program: 0,
                function: 0,
                environment: 0,
                home: None,
            },
            None,
        )
        .unwrap();
    let symbol = heap.create_symbol(&Local, &mut budget, None).unwrap();
    for (input, expected) in [
        (Value::Object(function), "function"),
        (Value::Null, "object"),
        (Value::Undefined, "undefined"),
        (Value::Symbol(symbol), "symbol"),
        (Value::BigInt(BigIntId::new(0)), "bigint"),
    ] {
        let result = ready(unary(
            &Local,
            &mut budget,
            &mut heap,
            UnaryOp::Typeof,
            input,
        ))
        .unwrap();
        assert!(
            text(&heap, result)
                .iter()
                .copied()
                .eq(expected.encode_utf16())
        );
    }
}

/// Symbols produce type errors for numeric conversion and ordering, yet
/// comparison against an unlike primitive is false without conversion.
#[test]
fn symbol_operations() {
    let mut heap = Heap::new();
    let mut budget = Budget::new(&Policy::default());
    ready(heap.reserve(&Local, &mut budget, 1, 0)).unwrap();
    let value = Value::Symbol(heap.create_symbol(&Local, &mut budget, None).unwrap());
    assert_eq!(
        ready(unary(&Local, &mut budget, &mut heap, UnaryOp::Plus, value)).unwrap(),
        BuiltinStep::Error(ErrorKind::Type)
    );
    for (op, expected) in [
        (BinaryOp::Less, BuiltinStep::Error(ErrorKind::Type)),
        (BinaryOp::Equal, BuiltinStep::Return(Value::Boolean(false))),
        (BinaryOp::In, BuiltinStep::Error(ErrorKind::Type)),
    ] {
        assert_eq!(
            ready(binary(
                &Local,
                &mut budget,
                &mut heap,
                op,
                value,
                Value::Boolean(true)
            ))
            .unwrap(),
            expected
        );
    }
}

/// A leaf operation can reject mixed arithmetic without an integer store.
/// `BigInt` arithmetic and numeric comparisons require the resumable driver.
#[test]
fn bigint_dispatch() {
    for mut policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        let big = Value::BigInt(BigIntId::new(0));
        let num = Value::Number(1.0);
        let mut apply = |op| ready(unary(&Local, &mut budget, &mut heap, op, big));
        assert_eq!(apply(UnaryOp::ToNumeric).unwrap(), BuiltinStep::Return(big));
        assert_eq!(
            apply(UnaryOp::Plus).unwrap(),
            BuiltinStep::Error(ErrorKind::Type)
        );
        assert!(matches!(apply(UnaryOp::Minus), Err(Fault::Unsupported)));

        let mut apply = |op, a, b| ready(binary(&Local, &mut budget, &mut heap, op, a, b));
        for (a, b) in [(big, num), (num, big)] {
            assert_eq!(
                apply(BinaryOp::Multiply, a, b).unwrap(),
                BuiltinStep::Error(ErrorKind::Type)
            );
            assert_eq!(
                apply(BinaryOp::StrictEqual, a, b).unwrap(),
                BuiltinStep::Return(Value::Boolean(false))
            );
            for op in [BinaryOp::Equal, BinaryOp::Less] {
                assert!(matches!(apply(op, a, b), Err(Fault::Unsupported)));
            }
        }
        assert!(matches!(
            apply(BinaryOp::Multiply, big, big),
            Err(Fault::Unsupported)
        ));
        assert_eq!(budget.used(Resource::MemoryBytes), 0);

        let digits = string(&mut heap, &mut budget, &[49, 50, 51]);
        policy.set(Resource::Fuel, Limit::Finite(1));
        for (a, b) in [(big, digits), (digits, big)] {
            assert!(matches!(
                ready(binary(
                    &Local,
                    &mut Budget::new(&policy),
                    &mut heap,
                    BinaryOp::Multiply,
                    a,
                    b
                )),
                Err(Fault::Exhausted(Resource::Fuel))
            ));
        }
    }
}

/// Only the `[[IsHTMLDDA]]` brand changes loose nullish equality, even when unbound.
/// Operators that may need guest hooks cannot take this direct path.
#[test]
fn object_dispatch() {
    for policy in [Policy::default(), Policy::permissive()] {
        let mut heap = Heap::new();
        let mut budget = Budget::new(&policy);
        ready(heap.reserve(&Local, &mut budget, 2, 0)).unwrap();
        for (kind, equal) in [
            (ObjectKind::Ordinary, false),
            (
                ObjectKind::host_function(jillclimb_heap::HostCallable::HtmlDda),
                true,
            ),
        ] {
            let object =
                Value::Object(heap.create_object(&Local, &mut budget, kind, None).unwrap());
            let bytes = budget.used(Resource::MemoryBytes);
            let mut apply = |op, a, b| ready(binary(&Local, &mut budget, &mut heap, op, a, b));
            for nullish in [Value::Null, Value::Undefined] {
                for (a, b) in [(object, nullish), (nullish, object)] {
                    for (op, expected) in [
                        (BinaryOp::Equal, equal),
                        (BinaryOp::NotEqual, !equal),
                        (BinaryOp::StrictEqual, false),
                    ] {
                        assert_eq!(
                            apply(op, a, b).unwrap(),
                            BuiltinStep::Return(Value::Boolean(expected))
                        );
                    }
                }
            }
            for op in [
                BinaryOp::In,
                BinaryOp::InstanceOf,
                BinaryOp::Equal,
                BinaryOp::Add,
            ] {
                assert!(matches!(
                    apply(op, Value::Number(1.0), object),
                    Err(Fault::Unsupported)
                ));
            }
            assert_eq!(budget.used(Resource::MemoryBytes), bytes);
        }
    }
}
