#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_bytecode::{BinaryOp, UnaryOp};
use jillclimb_operators::{binary, to_boolean, unary};
use jillclimb_value::Value;
use jillclimb_value::Value::{Boolean, Null, Number, Undefined};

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
        (BinaryOp::Exponentiate, f64::NAN, 0.0, 1.0),
        (BinaryOp::Exponentiate, -0.0, -3.0, f64::NEG_INFINITY),
        (BinaryOp::Exponentiate, -1.0, f64::INFINITY, f64::NAN),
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

/// Equality only coerces unlike, non-nullish primitives. Numeric comparison
/// treats NaN as unordered and the two signed zeros as equal.
#[test]
fn comparisons() {
    for (left, right, strict, loose) in [
        (Number(0.0), Number(-0.0), true, true),
        (Number(f64::NAN), Number(f64::NAN), false, false),
        (Null, Undefined, false, true),
        (Null, Boolean(false), false, false),
        (Boolean(true), Number(1.0), false, true),
        (Number(0.0), Undefined, false, false),
    ] {
        for (op, expected) in [
            (BinaryOp::StrictEqual, strict),
            (BinaryOp::StrictNotEqual, !strict),
            (BinaryOp::Equal, loose),
            (BinaryOp::NotEqual, !loose),
        ] {
            assert_eq!(binary::<()>(op, left, right).unwrap(), Boolean(expected));
            assert_eq!(binary::<()>(op, right, left).unwrap(), Boolean(expected));
        }
    }
    for op in [
        BinaryOp::Less,
        BinaryOp::LessEqual,
        BinaryOp::Greater,
        BinaryOp::GreaterEqual,
    ] {
        assert_eq!(binary::<()>(op, Undefined, Null).unwrap(), Boolean(false));
    }
    assert_eq!(
        binary::<()>(BinaryOp::LessEqual, Null, Number(-0.0)).unwrap(),
        Boolean(true)
    );
}

/// Shift counts wrap modulo 32, and only unsigned right shift can yield
/// an unsigned 32-bit result.
#[test]
fn bitwise_operations() {
    for (op, left, right, expected) in [
        (BinaryOp::LeftShift, 1.0, -1.5, -2_147_483_648.0),
        (BinaryOp::RightShift, -3.0, 33.0, -2.0),
        (BinaryOp::UnsignedRightShift, -1.0, 32.0, 4_294_967_295.0),
        (BinaryOp::BitAnd, -1.0, 5.5, 5.0),
        (BinaryOp::BitOr, f64::INFINITY, 4_294_967_295.0, -1.0),
        (BinaryOp::BitXor, -1.0, -1.0, 0.0),
    ] {
        check(
            binary::<()>(op, Number(left), Number(right)).unwrap(),
            expected,
        );
    }
}

/// Updates use numeric addition and subtraction. Postfix conversion must
/// retain negative zero, and large increments round to binary64.
#[test]
fn updates() {
    check(unary::<()>(UnaryOp::ToNumeric, Number(-0.0)).unwrap(), -0.0);
    check(unary::<()>(UnaryOp::Increment, Null).unwrap(), 1.0);
    check(unary::<()>(UnaryOp::Decrement, Boolean(true)).unwrap(), 0.0);
    let large = 9_007_199_254_740_992.0;
    check(
        unary::<()>(UnaryOp::Increment, Number(large)).unwrap(),
        large,
    );
}
