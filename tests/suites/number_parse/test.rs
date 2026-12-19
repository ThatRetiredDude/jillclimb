//! Tests of shared numeric conversion independently of the lexer's grammar.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_number_parse::{
    Intl, LiteralRadix, decimal, intl, literal, parse_float, parse_int, string_to_number,
};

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

fn scaled_digits(coefficient: u64, factor: u8, power: usize) -> Vec<u8> {
    let mut digits = coefficient.to_string().into_bytes();
    for _ in 0..power {
        let mut carry = 0;
        for digit in digits.iter_mut().rev() {
            let product = (*digit - b'0') * factor + carry;
            *digit = b'0' + product % 10;
            carry = product / 10;
        }
        if carry != 0 {
            digits.insert(0, b'0' + carry);
        }
    }
    digits
}

/// Halfway values around zero and the smallest normal round to even.
/// A digit beyond the retained prefix can still tip an exact tie.
#[test]
fn subnormal_midpoints() {
    for lower in [0_u64, 1, (1 << 52) - 1, 1 << 52] {
        // The midpoint is (2*lower + 1) * 5^1075 * 10^-1075.
        let digits = scaled_digits(2 * lower + 1, 5, 1075);
        let midpoint = String::from_utf8(digits).unwrap();
        assert_eq!(
            read(&format!("{midpoint}e-1075")).to_bits(),
            lower + (lower & 1)
        );
        assert_eq!(
            read(&format!("{midpoint}{}1e-1176", "0".repeat(100))).to_bits(),
            lower + 1
        );
    }
}

/// The tie at MAX + 2^970 carries into infinity. One integer below
/// the midpoint still rounds to the largest finite binary64.
#[test]
fn overflow_midpoint() {
    let mut digits = scaled_digits((1 << 54) - 1, 2, 970);
    assert_eq!(decimal(&digits, FREE), Ok(Some(f64::INFINITY)));
    let digit = digits.last_mut().unwrap();
    assert!(*digit > b'0');
    *digit -= 1;
    assert_eq!(decimal(&digits, FREE), Ok(Some(f64::MAX)));
}

/// Compare short, multiword and truncated coefficients across the full
/// exponent range with the host's independent decimal parser.
#[test]
fn decimal_rounding_matches_host() {
    let mut state = 0x5abe_c231_7d49_f068_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    for power in -324..=308 {
        for width in [1, 15, 16, 17, 19, 20, 38, 39, 768, 800] {
            let mut text = (1 + next() % 9).to_string();
            text.push('.');
            for _ in 1..width {
                text.push(char::from(b'0' + u8::try_from(next() % 10).unwrap()));
            }
            text.push('e');
            text.push_str(&power.to_string());
            assert_eq!(
                read(&text).to_bits(),
                text.parse::<f64>().unwrap().to_bits(),
                "{text}"
            );
        }
    }
}

/// Nondecimal literals round once, including a carry to the next binade
/// or infinity. Low bits in distant words affect the decision at a tie.
#[test]
fn radix_rounding() {
    for (text, radix, expected) in [
        ("000111", LiteralRadix::Octal, 73.0),
        ("1_2.5e1_0", LiteralRadix::Decimal, 125_000_000_000.0),
        ("F_f", LiteralRadix::Hexadecimal, 255.0),
        (
            "20_0000_0000_0001",
            LiteralRadix::Hexadecimal,
            9_007_199_254_740_992.0,
        ),
        (
            "20_0000_0000_0003",
            LiteralRadix::Hexadecimal,
            9_007_199_254_740_996.0,
        ),
        (
            "3f_ffff_ffff_ffff",
            LiteralRadix::Hexadecimal,
            18_014_398_509_481_984.0,
        ),
    ] {
        assert_eq!(literal(text.as_bytes(), radix, FREE), Ok(Some(expected)));
    }
    let overflow = "1".repeat(1025);
    assert_eq!(
        literal(overflow.as_bytes(), LiteralRadix::Binary, FREE),
        Ok(Some(f64::INFINITY))
    );
    let below = format!("{}0{}", "1".repeat(53), "1".repeat(970));
    assert_eq!(
        literal(below.as_bytes(), LiteralRadix::Binary, FREE),
        Ok(Some(f64::MAX))
    );
    let at = format!("{}{}", "1".repeat(54), "0".repeat(970));
    assert_eq!(
        literal(at.as_bytes(), LiteralRadix::Binary, FREE),
        Ok(Some(f64::INFINITY))
    );
    let binade = f64::from_bits(2046 << 52);
    let tie = format!("1{}1{}", "0".repeat(52), "0".repeat(970));
    let above = format!("1{}1{}1", "0".repeat(52), "0".repeat(969));
    assert_eq!(
        literal(tie.as_bytes(), LiteralRadix::Binary, FREE),
        Ok(Some(binade))
    );
    assert_eq!(
        literal(above.as_bytes(), LiteralRadix::Binary, FREE),
        Ok(Some(binade.next_up()))
    );
}

/// Source literals accept fewer radices than `parseInt` and require complete
/// input even when the integer prefix is already too large for binary64.
#[test]
fn literal_and_integer_prefix_boundaries() {
    let digits = [u16::from(b'1'); 2];
    for (radix, expected) in [(0, 11.0), (3, 4.0), (36, 37.0)] {
        assert_eq!(parse_int(&digits, radix, FREE), Ok(expected));
    }
    let mut digits = vec![u16::from(b'1'); 1100];
    assert_eq!(
        literal(&digits, LiteralRadix::Binary, FREE),
        Ok(Some(f64::INFINITY))
    );
    // This unpaired surrogate has an ASCII digit in its low byte.
    digits.push(0xd831);
    assert_eq!(literal(&digits, LiteralRadix::Binary, FREE), Ok(None));
    assert_eq!(parse_int(&digits, 2, FREE), Ok(f64::INFINITY));
}

/// Conversion propagates the original meter failure at every consumed unit,
/// including ignored separators. Retrying starts from the original input.
#[test]
fn cancellation() {
    let input = b"1_000.5e+2";
    for limit in 0..=input.len() {
        let mut count = 0;
        let result = literal(input, LiteralRadix::Decimal, || {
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

/// An incomplete Infinity token has no numeric prefix. Charge the first
/// mismatch before rejecting it, without reading the suffix or writing digits.
#[test]
fn infinity_lookahead() {
    fn meter(limit: usize) -> impl FnMut() -> Result<(), usize> {
        let mut remaining = limit;
        move || {
            remaining = remaining.checked_sub(1).ok_or(limit)?;
            Ok(())
        }
    }

    let token: Vec<_> = "-Infinity".encode_utf16().collect();
    for at in 1..=token.len() {
        let mut input = token[..at].to_vec();
        input.extend([0xd800, u16::from(b'0')]);
        let mut output = [b'?'; 4];
        assert_eq!(parse_float(&input, meter(at)), Err(at));
        assert_eq!(string_to_number(&input, meter(at)), Err(at));
        assert_eq!(intl(&input, &mut output, meter(at)).unwrap_err(), at);
        assert_eq!(output, [b'?'; 4]);

        let prefix = parse_float(&input, meter(at + 1)).unwrap();
        if at == token.len() {
            assert_eq!(prefix, f64::NEG_INFINITY);
        } else {
            assert!(prefix.is_nan());
        }
        assert!(string_to_number(&input, meter(at + 1)).unwrap().is_nan());
        assert!(
            matches!(intl(&input, &mut output, meter(at + 1)), Ok(Some(Intl::Special(n))) if n.is_nan())
        );
        assert_eq!(output, [b'?'; 4]);
    }
}

/// Intl keeps the mathematical value of a numeric string, including digits
/// beyond binary64 precision in decimal and unsigned radix input.
#[test]
fn exact_intl_values() {
    let mut output = [0; 412];
    for (text, expected, order, sign) in [
        ("9007199254740993", "9007199254740993", 15, false),
        (" 0x20000000000001 ", "9007199254740993", 15, false),
        ("0O77", "63", 1, false),
        ("0b100011", "35", 1, false),
        ("\u{feff}-000.010012e5\n", "10012", 3, true),
        ("00001.23000e-3", "123000", -3, false),
        ("5e-324", "5", -324, false),
        ("1.7976931348623158e308", "17976931348623158", 308, false),
        ("+0.03", "3", -2, false),
    ] {
        let input: Vec<_> = text.encode_utf16().collect();
        let Some(Intl::Exact {
            digits,
            exponent,
            negative,
            sticky,
        }) = intl(&input, &mut output, FREE).unwrap()
        else {
            panic!("missing exact result for {text}");
        };
        assert_eq!(digits, expected.as_bytes(), "{text}");
        assert_eq!(exponent, order, "{text}");
        assert_eq!(negative, sign, "{text}");
        assert!(!sticky, "{text}");
    }
}

/// Signed zeros, infinity, invalid grammar and lone surrogates have the
/// same special results as `StringToNumber` and require no output storage.
#[test]
fn intl_special_values() {
    for text in [
        "",
        "  ",
        "-0",
        "0x000",
        "-.0000",
        "-2e-324",
        "+Infinity",
        "-Infinity",
        "-1.7976931348623159e308",
        "NaN",
        "-0x1",
        "0o8",
        "2e",
        "6_5",
        "2n",
    ] {
        let input: Vec<_> = text.encode_utf16().collect();
        let Some(Intl::Special(value)) = intl(&input, &mut [], FREE).unwrap() else {
            panic!("missing special value {text}");
        };
        assert_eq!(
            value.to_bits(),
            string_to_number(&input, FREE).unwrap().to_bits(),
            "{text}"
        );
    }
    assert!(
        matches!(intl(&[0xd800], &mut [], FREE).unwrap(), Some(Intl::Special(n)) if n.is_nan())
    );
    assert!(intl(&[49], &mut [], FREE).unwrap().is_none());
    let huge: Vec<_> = format!("0x{}", "f".repeat(256)).encode_utf16().collect();
    assert!(
        matches!(intl(&huge, &mut [], FREE).unwrap(), Some(Intl::Special(n)) if n.is_infinite())
    );
}

/// Discarding zero tails is exact. One nonzero digit after arbitrarily
/// many zeros must still affect rounding. Charge refusal leaves output alone.
#[test]
fn intl_prefix_and_refusal() {
    for tail in ["0", "1"] {
        let input: Vec<_> = format!("1.{}{}", "0".repeat(10_000), tail)
            .encode_utf16()
            .collect();
        let mut output = [0; 412];
        let Some(Intl::Exact {
            digits,
            exponent,
            sticky,
            ..
        }) = intl(&input, &mut output, FREE).unwrap()
        else {
            panic!("missing value");
        };
        assert_eq!(exponent, 0);
        assert_eq!(digits.len(), 412);
        assert_eq!(digits[0], b'1');
        assert!(digits[1..].iter().all(|d| *d == b'0'));
        assert_eq!(sticky, tail == "1");
    }
    for (text, nonzero) in [
        ("0x2710", false),
        ("0x2711", true),
        ("10001", true),
        ("10000", false),
    ] {
        let input: Vec<_> = text.encode_utf16().collect();
        let mut output = [0; 3];
        let Some(Intl::Exact {
            digits,
            exponent,
            sticky,
            ..
        }) = intl(&input, &mut output, FREE).unwrap()
        else {
            panic!("missing value");
        };
        assert_eq!(digits, b"100");
        assert_eq!(exponent, 4);
        assert_eq!(sticky, nonzero);
        for limit in 0..input.len() {
            let mut count = 0;
            let mut output = [91; 3];
            let error = intl(&input, &mut output, || {
                count += 1;
                if count > limit { Err(limit) } else { Ok(()) }
            })
            .unwrap_err();
            assert_eq!(error, limit);
            assert_eq!(output, [91; 3]);
        }
    }
}

/// Reproducible multiword conversions agree with host integer spelling
/// across all three unsigned radices, including crossings of a word boundary.
#[test]
fn intl_radices() {
    let mut state = 0x33fd_c40b_9e81_c96a_00ff_0de2_a542_6a67u128;
    let mut storage = [0; 39];
    for _ in 0..128 {
        state ^= state << 23;
        state ^= state >> 17;
        state ^= state << 26;
        let expected = state.to_string();
        for text in [
            format!("0b{state:b}"),
            format!("0o{state:o}"),
            format!("0x{state:x}"),
        ] {
            let input: Vec<_> = text.encode_utf16().collect();
            let Some(Intl::Exact {
                digits,
                exponent,
                negative,
                sticky,
            }) = intl(&input, &mut storage, FREE).unwrap()
            else {
                panic!("missing integer");
            };
            assert_eq!(digits, expected.as_bytes());
            assert_eq!(exponent, i32::try_from(expected.len()).unwrap() - 1);
            assert!(!negative && !sticky);
        }
    }
}
