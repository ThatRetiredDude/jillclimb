//! Independent examples for the shared binary64 fixture adapter.
#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_decimal_spelling::{InvalidDecimal, fixed, precision, shortest};

/// The decimal point is one more than the exponent. Both endpoints
/// of the fixed interval are inclusive and minus zero loses its sign.
#[test]
fn shortest_notation() {
    for (negative, digits, point, expected) in [
        (true, "0", 1, "0"),
        (false, "5", -323, "5e-324"),
        (true, "321", -6, "-3.21e-7"),
        (false, "321", -5, "0.00000321"),
        (true, "123", 0, "-0.123"),
        (false, "123", 2, "12.3"),
        (false, "123", 3, "123"),
        (true, "1", 21, "-100000000000000000000"),
        (false, "12", 22, "1.2e+21"),
        (false, "17976931348623157", 309, "1.7976931348623157e+308"),
    ] {
        assert_eq!(shortest(negative, digits, point).unwrap(), expected);
    }
}

/// Fixed always prints the specified number of fractional places,
/// including empty coefficients and carries that increase the point.
#[test]
fn fixed_padding() {
    for (digits, point, places, expected) in [
        ("", 0, 0, "0"),
        ("", -3, 3, "0.000"),
        ("1", -2, 3, "0.001"),
        ("2", 0, 3, "0.200"),
        ("1", 2, 2, "10.00"),
        ("2", 4, 0, "2000"),
        ("999999999999999868928", 21, 2, "999999999999999868928.00"),
    ] {
        assert_eq!(fixed(digits, point, places).unwrap(), expected);
    }
    assert_eq!(
        fixed("3", 1, 100).unwrap(),
        format!("3.{}", "0".repeat(100))
    );
}

/// Significant digits include trailing zeros. Rounding can shift
/// the point across either threshold for exponential notation.
#[test]
fn precision_padding() {
    for (digits, point, count, expected) in [
        ("2", -6, 3, "2.00e-7"),
        ("2", -5, 3, "0.00000200"),
        ("45", 2, 4, "45.00"),
        ("45", 4, 4, "4500"),
        ("45", 5, 4, "4.500e+4"),
        ("1", 2, 1, "1e+1"),
        ("2", 309, 1, "2e+308"),
    ] {
        assert_eq!(precision(digits, point, count).unwrap(), expected);
    }
}

/// Impossible widths, non-canonical coefficients and extreme points
/// must fail before indexing, width arithmetic or output allocation.
#[test]
fn reject_bad_vectors() {
    use InvalidDecimal::{Digits, Point, Precision};
    for bad in [
        "",
        "09",
        "10",
        "١",
        "1e3",
        "12.3",
        "1,",
        "-1",
        "123456789123456789",
    ] {
        assert_eq!(shortest(false, bad, 1), Err(Digits));
    }
    assert_eq!(shortest(false, "0", 0), Err(Digits));
    for point in [i32::MIN, -324, 310, i32::MAX] {
        assert_eq!(precision("1", point, 1), Err(Point));
        assert_eq!(shortest(true, "2", point), Err(Point));
        assert_eq!(fixed("2", point, 100), Err(Point));
    }
    assert_eq!(fixed("", 0, 1), Err(Digits));
    assert_eq!(fixed("1", -2, 2), Err(Digits));
    assert_eq!(fixed("1", -2, 1), Err(Point));
    assert_eq!(fixed("123", 1, 1), Err(Digits));
    assert_eq!(fixed("1", 1, 101), Err(Precision));
    assert_eq!(precision("123", 1, 2), Err(Digits));
    assert_eq!(precision("1", 1, 0), Err(Precision));
    assert_eq!(precision("1", 1, 101), Err(Precision));
}
