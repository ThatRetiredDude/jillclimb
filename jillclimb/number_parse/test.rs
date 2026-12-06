//! Tests of shared numeric conversion independently of the lexer's grammar.
#![cfg(test)]
#![forbid(unsafe_code)]

use number_parse::{decimal, literal};

const FREE: fn() -> Result<(), ()> = || Ok(());

fn read(text: &str) -> f64 {
    decimal(text.as_bytes(), FREE).unwrap().unwrap()
}

/// Full decimal conversion rejects a nondecimal suffix and preserves the sign
/// on zero, including when an enormous exponent causes underflow.
#[test]
fn complete_decimal() {
    for text in [
        "", ".", "-", "17.e+", ".e12", "1.2.3", "0xff", "1_2", "1 ", "NaN", "Infinity",
    ] {
        assert_eq!(decimal(text.as_bytes(), FREE), Ok(None), "{text}");
    }
    for (text, expected) in [
        ("007.8750", 7.875),
        ("+3.E-02", 0.03),
        ("-.000012500", -0.000_012_5),
        ("-0e1000000", -0.0),
        ("-1e-99999999999999999999999999999999999999999", -0.0),
        ("1.7976931348623157e308", f64::MAX),
        ("-1.7976931348623159e308", f64::NEG_INFINITY),
        ("2.2250738585072014e-308", f64::MIN_POSITIVE),
        ("5e-324", f64::from_bits(1)),
        ("2e-324", 0.0),
    ] {
        let input: Vec<_> = text.encode_utf16().collect();
        assert_eq!(
            decimal(&input, FREE).unwrap().unwrap().to_bits(),
            expected.to_bits(),
            "{text}"
        );
    }
}

/// Discarded digits can tip an exact halfway value. Long mantissas and
/// exponents can cancel, even beyond the internal rounding precision.
#[test]
fn distant_digits() {
    let zeros = "0".repeat(70_000);
    let midpoint = "1.00000000000000011102230246251565404236316680908203125";
    assert_eq!(read(&format!("{midpoint}{zeros}")), 1.0);
    assert_eq!(read(&format!("{midpoint}{zeros}1")), 1.0_f64.next_up());
    assert_eq!(read(&format!(".{zeros}125e70000")), 0.125);
    assert_eq!(read(&format!("125{zeros}e-70003")), 0.125);
}

/// Nondecimal literals round once, including a carry to the next binade
/// or infinity. Low bits in distant words affect the decision at a tie.
#[test]
fn radix_rounding() {
    for (text, radix, expected) in [
        ("000111", 8, 73.0),
        ("1_2.5e1_0", 10, 125_000_000_000.0),
        ("F_f", 16, 255.0),
        ("20_0000_0000_0001", 16, 9_007_199_254_740_992.0),
        ("20_0000_0000_0003", 16, 9_007_199_254_740_996.0),
        ("3f_ffff_ffff_ffff", 16, 18_014_398_509_481_984.0),
    ] {
        assert_eq!(literal(text.as_bytes(), radix, FREE), Ok(Some(expected)));
    }
    let overflow = "1".repeat(1025);
    assert_eq!(
        literal(overflow.as_bytes(), 2, FREE),
        Ok(Some(f64::INFINITY))
    );
    let below = format!("{}0{}", "1".repeat(53), "1".repeat(970));
    assert_eq!(literal(below.as_bytes(), 2, FREE), Ok(Some(f64::MAX)));
    let at = format!("{}{}", "1".repeat(54), "0".repeat(970));
    assert_eq!(literal(at.as_bytes(), 2, FREE), Ok(Some(f64::INFINITY)));
    let binade = f64::from_bits(2046 << 52);
    let tie = format!("1{}1{}", "0".repeat(52), "0".repeat(970));
    let above = format!("1{}1{}1", "0".repeat(52), "0".repeat(969));
    assert_eq!(literal(tie.as_bytes(), 2, FREE), Ok(Some(binade)));
    assert_eq!(
        literal(above.as_bytes(), 2, FREE),
        Ok(Some(binade.next_up()))
    );
}

/// Conversion propagates the original meter failure at every consumed unit,
/// including ignored separators. Retrying starts from the original input.
#[test]
fn cancellation() {
    let input = b"1_000.5e+2";
    for limit in 0..=input.len() {
        let mut count = 0;
        let result = literal(input, 10, || {
            if count == limit {
                return Err(limit);
            }
            count += 1;
            Ok(())
        });
        assert_eq!(count, limit);
        if limit == input.len() {
            assert_eq!(result, Ok(Some(100_050.0)));
        } else {
            assert_eq!(result, Err(limit));
        }
    }
}
