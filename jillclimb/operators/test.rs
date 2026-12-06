#![forbid(unsafe_code)]
#![cfg(test)]

use bytecode::{BinaryOp, UnaryOp};
use operators::{binary, to_boolean, unary};
use value::Value;
use value::Value::{Boolean, Null, Number, Undefined};

fn check(value: Value, expected: f64) {
    let Number(number) = value else {
        panic!("expected a Number, got {value:?}")
    };
    assert_eq!(number.to_bits(), expected.to_bits());
}

/// Null and booleans convert to exact numbers. Undefined yields NaN.
/// Negating null preserves the negative zero required by Number negation.
#[test]
fn primitive_conversions() {
    for (value, numeric, truth) in [
        (Undefined, f64::NAN, false),
        (Null, 0.0, false),
        (Boolean(false), 0.0, false),
        (Boolean(true), 1.0, true),
        (Number(-0.0), -0.0, false),
        (Number(f64::NAN), f64::NAN, false),
        (Number(f64::INFINITY), f64::INFINITY, true),
        (Number(f64::from_bits(1)), f64::from_bits(1), true),
    ] {
        check(unary::<()>(UnaryOp::Plus, value).unwrap(), numeric);
        assert_eq!(unary::<()>(UnaryOp::Void, value).unwrap(), Undefined);
        assert_eq!(unary::<()>(UnaryOp::Not, value).unwrap(), Boolean(!truth));
        assert_eq!(to_boolean::<()>(value).unwrap(), truth);
    }
    check(unary::<()>(UnaryOp::Minus, Null).unwrap(), -0.0);
    check(
        unary::<()>(UnaryOp::BitNot, Number(4_294_967_298.75)).unwrap(),
        -3.0,
    );
}

/// Remainder truncates toward zero, carries the dividend's sign, and
/// handles infinity, zero and NaN without raising a native exception.
#[test]
fn number_operations() {
    for (op, left, right, expected) in [
        (BinaryOp::Add, -0.0, -0.0, -0.0),
        (BinaryOp::Subtract, -0.0, 0.0, -0.0),
        (BinaryOp::Multiply, -1.0, 0.0, -0.0),
        (BinaryOp::Divide, 1.0, -0.0, f64::NEG_INFINITY),
        (BinaryOp::Divide, 0.0, 0.0, f64::NAN),
        (BinaryOp::Remainder, -5.5, 2.0, -1.5),
        (BinaryOp::Remainder, -4.0, -2.0, -0.0),
        (BinaryOp::Remainder, -1.0, f64::INFINITY, -1.0),
        (BinaryOp::Remainder, 0.0, 0.0, f64::NAN),
        (BinaryOp::Remainder, f64::INFINITY, 1.0, f64::NAN),
    ] {
        check(
            binary::<()>(op, Number(left), Number(right)).unwrap(),
            expected,
        );
    }
    check(
        binary::<()>(BinaryOp::Add, Null, Boolean(true)).unwrap(),
        1.0,
    );
}
