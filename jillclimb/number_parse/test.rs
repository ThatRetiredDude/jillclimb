//! Tests of shared numeric conversion independently of the lexer's grammar.
#![cfg(test)]
#![forbid(unsafe_code)]

use number_parse::{decimal, literal, parse_float, parse_int, string_to_number};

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

/// Number accepts a complete string while `parseFloat` accepts a decimal
/// prefix. Neither treats Unicode digits or unpaired surrogates as ASCII.
#[test]
fn numeric_strings() {
    let nan = f64::NAN;
    let inf = f64::INFINITY;
    for (text, number, prefix) in [
        ("", 0.0, nan),
        ("\u{feff}\u{a0}\u{b}\u{2029}", 0.0, nan),
        ("\u{85}3", nan, nan),
        ("１２", nan, nan),
        (" \r.125e1\t", 1.25, 1.25),
        ("-0.", -0.0, -0.0),
        ("0e+1", 0.0, 0.0),
        ("00089", 89.0, 89.0),
        ("0xFF", 255.0, 0.0),
        ("0o20", 16.0, 0.0),
        (" 0B101\u{2028}", 5.0, 0.0),
        ("+0x10", nan, 0.0),
        ("-0x10", nan, -0.0),
        ("0o8", nan, 0.0),
        ("0x", nan, 0.0),
        ("0+1", nan, 0.0),
        ("+Infinity", inf, inf),
        ("-Infinityx", nan, -inf),
        ("infinity", nan, nan),
        ("2_3", nan, 2.0),
        ("1e+2e-3", nan, 100.0),
        ("-.1e+", nan, -0.1),
        ("1n", nan, 1.0),
        ("1 2", nan, 1.0),
        ("--1", nan, nan),
    ] {
        let input: Vec<_> = text.encode_utf16().collect();
        assert_eq!(
            string_to_number(&input, FREE).unwrap().to_bits(),
            number.to_bits(),
            "{text}"
        );
        assert_eq!(
            parse_float(&input, FREE).unwrap().to_bits(),
            prefix.to_bits(),
            "{text}"
        );
    }
    let input = [0x0032, 0xd830];
    assert!(string_to_number(&input, FREE).unwrap().is_nan());
    assert_eq!(parse_float(&input, FREE), Ok(2.0));
}

/// `parseInt` strips an optional hexadecimal prefix only for radix 0 or
/// 16. The first nondigit ends the input, without erasing a negative zero.
#[test]
fn integer_strings() {
    for (text, radix, expected) in [
        (" \u{feff}-0X80", 0, -128.0),
        ("+0xAaE!", 16, 2734.0),
        ("-0xf", 10, -0.0),
        ("-0b1", 0, -0.0),
        ("0b1", 16, 177.0),
        ("0x", 36, 33.0),
        ("0x", 0, f64::NAN),
        ("0", 0, 0.0),
        ("a", 10, f64::NAN),
        ("0", 37, f64::NAN),
        ("9", 1, f64::NAN),
        ("9", -1, f64::NAN),
        ("1e02", 10, 1.0),
        ("102.", 3, 11.0),
        ("ZZ", 36, 1295.0),
    ] {
        let input: Vec<_> = text.encode_utf16().collect();
        assert_eq!(
            parse_int(&input, radix, FREE).unwrap().to_bits(),
            expected.to_bits(),
            "{text}"
        );
    }
}

/// Here adjacent binary64 integers are 16 apart. The exact hexadecimal
/// value is one below their midpoint, so both conversions must round down.
#[test]
fn hexadecimal_rounding_below_midpoint() {
    let input: Vec<_> = "0x17ffffffffffff7".encode_utf16().collect();
    let expected = 0x4377_ffff_ffff_ffff;
    assert_eq!(string_to_number(&input, FREE).unwrap().to_bits(), expected);
    assert_eq!(parse_int(&input, 16, FREE).unwrap().to_bits(), expected);
}

/// Whitespace, prefixes and incomplete exponents consume budget even
/// when an uncharged suffix would yield an ordinary value or NaN.
#[test]
fn string_metering() {
    for text in [" \t0xff ", "-Infinity", " .7e+"] {
        let input: Vec<_> = text.encode_utf16().collect();
        for limit in 0..input.len() {
            let mut count = 0;
            let result = string_to_number(&input, || {
                count += 1;
                if count > limit { Err(limit) } else { Ok(()) }
            });
            assert_eq!(result, Err(limit), "{text}");
            assert_eq!(count, limit + 1);
        }
    }
}
