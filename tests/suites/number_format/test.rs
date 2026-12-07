//! Observable rounding and range behavior of the precision methods.
#![cfg(test)]
#![forbid(unsafe_code)]

use core::error::Error;

use jillclimb_number_format::{Decimal, FormatError, exponential, fixed, precision};

fn check(result: Result<Decimal, FormatError>, expected: &str) {
    let text = result.unwrap();
    assert_eq!(str::from_utf8(text.as_bytes()).unwrap(), expected);
}

/// A decimal halfway case chooses the larger magnitude. The binary input
/// matters even when its shortest decimal spelling looks like a tie.
#[test]
fn rounding() {
    check(fixed(1.125_f64.next_down(), Some(2.0)), "1.12");
    check(fixed(1.125, Some(2.0)), "1.13");
    check(fixed(-1.125, Some(2.0)), "-1.13");
    check(precision(1.125, Some(3.0)), "1.13");
    check(exponential(-1.125, Some(2.0)), "-1.13e+0");
    check(fixed(1.005, Some(2.0)), "1.00");
    check(fixed(0.5, None), "1");
    check(fixed(0.5_f64.next_down(), None), "0");
    check(fixed(-0.005, Some(2.0)), "-0.01");
    check(fixed(-0.005_f64.next_down(), Some(2.0)), "-0.00");
}

/// A carry can increase the integer width or switch notation in either direction.
#[test]
fn carry() {
    check(fixed(-99.999, Some(2.0)), "-100.00");
    check(precision(999.5, Some(3.0)), "1.00e+3");
    check(precision(999.5_f64.next_down(), Some(3.0)), "999");
    check(precision(9.99e-7, Some(2.0)), "0.0000010");
    check(precision(9.99e-7, Some(3.0)), "9.99e-7");
    check(exponential(999.5, Some(2.0)), "1.00e+3");
}

/// Negative zero loses its sign. Negative nonzero values that round to zero keep it.
#[test]
fn signed_zero() {
    check(fixed(-0.0, Some(2.0)), "0.00");
    check(exponential(-0.0, None), "0e+0");
    check(exponential(-0.0, Some(0.0)), "0e+0");
    check(exponential(-0.0, Some(2.0)), "0.00e+0");
    check(precision(-0.0, Some(3.0)), "0.00");
    check(fixed(-f64::from_bits(1), None), "-0");
    check(fixed(-0.003, Some(2.0)), "-0.00");
}

/// Omission and the fixed magnitude threshold select the shortest spelling.
#[test]
fn shortest() {
    let value = 1_000_000_000_000_000_128.0;
    check(fixed(value, None), "1000000000000000128");
    check(precision(value, None), "1000000000000000100");
    check(exponential(value, None), "1.0000000000000001e+18");
    check(exponential(1.23, None), "1.23e+0");
    check(exponential(1.23, Some(f64::NAN)), "1e+0");
    check(fixed(-1e21, Some(100.0)), "-1e+21");
}

/// At maximum precision even the last retained digit is rounded from the
/// exact binary64 value, across subnormal and integer-width boundaries.
#[test]
fn maximum_counts() {
    check(
        fixed(-1e21_f64.next_down(), Some(100.9)),
        &format!("-999999999999999868928.{}", "0".repeat(100)),
    );
    check(
        fixed(2_f64.powi(-101), Some(100.0)),
        "0.0000000000000000000000000000003944304526105059027058642826413931148366032175545115023851394653320313",
    );
    check(
        precision(f64::from_bits(1), Some(100.0)),
        "4.940656458412465441765687928682213723650598026143247644255856825006755072702087518652998363616359924e-324",
    );
    check(
        exponential(1.0, Some(100.0)),
        &format!("1.{}e+0", "0".repeat(100)),
    );
}

/// Range checks follow argument truncation. Only `toFixed` validates the digit
/// count before returning an infinity or NaN spelling.
#[test]
fn ranges() {
    check(fixed(3.5, Some(-0.9)), "4");
    check(fixed(1.5, Some(f64::NAN)), "2");
    check(precision(1.5, Some(1.9)), "2");
    assert!(matches!(
        precision(1.5, Some(f64::NAN)),
        Err(FormatError::Range)
    ));
    assert!(matches!(precision(1.5, Some(0.9)), Err(FormatError::Range)));
    for value in [-1.0, 101.0, f64::INFINITY, f64::NEG_INFINITY, f64::MAX] {
        let count = Some(value);
        assert!(matches!(fixed(1e21, count), Err(FormatError::Range)));
        assert!(matches!(precision(1.0, count), Err(FormatError::Range)));
        assert!(matches!(exponential(1.0, count), Err(FormatError::Range)));
        for (number, spelling) in [
            (f64::NAN, "NaN"),
            (f64::INFINITY, "Infinity"),
            (f64::NEG_INFINITY, "-Infinity"),
        ] {
            check(fixed(number, Some(0.0)), spelling);
            assert!(matches!(fixed(number, count), Err(FormatError::Range)));
            check(precision(number, count), spelling);
            check(exponential(number, count), spelling);
        }
    }
}

/// Guest digit-count errors carry no storage cause. Converting a real
/// output refusal preserves both library errors without printing the digits.
#[test]
fn range_and_output_errors_are_distinct() {
    let range = fixed(-1e20, Some(101.0)).unwrap_err();
    assert!(matches!(range, FormatError::Range));
    assert!(range.source().is_none());
    assert_eq!(range.to_string(), "digit count outside the allowed range");

    let maximum = fixed(-1e20, Some(100.0)).unwrap();
    let bytes = maximum.as_bytes();
    assert_eq!(bytes.len(), 123);
    let mut extended = bytes.to_vec();
    extended.push(b'0');
    let capacity = Decimal::new(&extended).unwrap_err();
    let error = FormatError::from(capacity);
    let FormatError::Number(number) = error else {
        panic!("expected a terminal output error");
    };
    for forwarded in [error, FormatError::from(number)] {
        assert_eq!(forwarded.to_string(), "Number output buffer too small");
        let source = forwarded.source().unwrap();
        assert_eq!(source.downcast_ref(), Some(&number));
        let leaf = source.source().unwrap();
        assert_eq!(leaf.downcast_ref(), Some(&capacity));
        assert_eq!(leaf.to_string(), "invalid number output length");
        assert!(leaf.source().is_none());
    }
    assert_eq!(Decimal::new(bytes).unwrap(), maximum);
}
