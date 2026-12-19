#![forbid(unsafe_code)]
#![cfg(test)]

use std::cmp::Ordering;
use std::convert::Infallible;

use jillclimb_bigint::{BigInt, Error};
use jillclimb_bigint_convert::{
    FormatError, Integral, ParseError, Radix, compare_number, encode_literal, format,
    format_capacity, literal, parse, parse_capacity, parse_u64, to_number,
};
use jillclimb_host::run;

fn unlimited() -> impl FnMut() -> Result<(), Infallible> {
    || Ok(())
}

/// The exact result occupies only the planned prefix, even for -0 or the
/// largest finite Number. Non-integral and non-finite inputs always fail.
#[test]
fn binary64_range() {
    for exponent in 0..2048_u64 {
        for fraction in [0, 1, 1 << 51, (1 << 52) - 1] {
            for sign in [0, 1 << 63] {
                let number = f64::from_bits(sign | (exponent << 52) | fraction);
                if !number.is_finite() || number.fract() != 0.0 {
                    assert!(Integral::new(number).is_none());
                    continue;
                }
                let plan = Integral::new(number).unwrap();
                let len = plan.capacity();
                assert!(len <= 32);
                let mut output = [17; 33];
                if len != 0 {
                    let short = &mut output[..len - 1];
                    assert_eq!(
                        plan.write(short, &mut unlimited()).unwrap_err(),
                        Error::Capacity
                    );
                }
                let result = plan.write(&mut output, &mut unlimited()).unwrap();
                assert_eq!(result.limbs().len(), len);
                assert_eq!(result.negative(), number < 0.0);
                let expected = if number == 0.0 { 0.0 } else { number };
                assert_eq!(
                    to_number(result, &mut unlimited()).unwrap().to_bits(),
                    expected.to_bits()
                );
                assert_eq!(
                    compare_number(result, number, &mut unlimited()),
                    Ok(Some(Ordering::Equal))
                );
                assert_eq!(output[len], 17);
            }
        }
    }
}

/// Seeded magnitudes agree with host integer rounding, and comparing the
/// rounded neighbor still distinguishes integers on either side of it.
#[test]
fn mathematical_order() {
    let mut state = 0xaac5_31e7_cabd_3847_u128;
    for i in 0..4096 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let magnitude = state >> (1 + i % 127);
        let limbs = [
            magnitude as u32,
            (magnitude >> 32) as u32,
            (magnitude >> 64) as u32,
            (magnitude >> 96) as u32,
        ];
        let value = BigInt::finish(false, &limbs, &mut unlimited()).unwrap();
        let rounded = magnitude as f64;
        let order = magnitude.cmp(&(rounded as u128));
        assert_eq!(to_number(value, &mut unlimited()), Ok(rounded));
        assert_eq!(
            compare_number(value, rounded, &mut unlimited()),
            Ok(Some(order))
        );
        assert_eq!(
            compare_number(value.negated(), -rounded, &mut unlimited()),
            Ok(Some(order.reverse()))
        );
        assert_eq!(
            compare_number(value, rounded.next_up(), &mut unlimited()),
            Ok(Some(Ordering::Less))
        );
        assert_eq!(
            compare_number(value, rounded.next_down(), &mut unlimited()),
            Ok(Some(Ordering::Greater))
        );
    }
    assert_eq!(
        compare_number(BigInt::ONE, f64::NAN, &mut unlimited()),
        Ok(None)
    );
    assert_eq!(
        compare_number(BigInt::ZERO, -f64::from_bits(1), &mut unlimited()),
        Ok(Some(Ordering::Greater))
    );
    // ECMA-262 IsLessThan compares mathematical values across numeric
    // types. Truncating the fractional Number would change the relation.
    assert_eq!(
        compare_number(BigInt::NEG_ONE, -0.5, &mut unlimited()),
        Ok(Some(Ordering::Less))
    );
    assert_eq!(
        compare_number(BigInt::NEG_ONE, -1.5, &mut unlimited()),
        Ok(Some(Ordering::Greater))
    );
}

/// 2^200 + 2^147 is a tie. A distant low bit must break it.
#[test]
fn sticky_limb() {
    let mut limbs = [0, 0, 0, 0, 1 << 19, 0, 1 << 8];
    let low = 2_f64.powi(200);
    assert_eq!(
        to_number(BigInt::new(false, &limbs).unwrap(), &mut unlimited()),
        Ok(low)
    );
    limbs[0] = 1;
    let value = BigInt::new(false, &limbs).unwrap();
    assert_eq!(to_number(value, &mut unlimited()), Ok(low.next_up()));
    assert_eq!(
        compare_number(value, low.next_up(), &mut unlimited()),
        Ok(Some(Ordering::Less))
    );
}

/// 2^1024 - 2^970 rounds to infinity but is still strictly finite.
#[test]
fn overflow_boundary() {
    let mut limbs = [0; 32];
    limbs[31] = u32::MAX;
    limbs[30] = u32::MAX << 10;
    for magnitude in [&limbs[..], &[1; 33]] {
        let value = BigInt::new(false, magnitude).unwrap();
        assert_eq!(to_number(value, &mut unlimited()), Ok(f64::INFINITY));
        assert_eq!(
            compare_number(value, f64::INFINITY, &mut unlimited()),
            Ok(Some(Ordering::Less))
        );
        assert_eq!(
            to_number(value.negated(), &mut unlimited()),
            Ok(f64::NEG_INFINITY)
        );
        assert_eq!(
            compare_number(value.negated(), f64::NEG_INFINITY, &mut unlimited()),
            Ok(Some(Ordering::Greater))
        );
    }
    limbs[30] -= 1;
    limbs[..30].fill(u32::MAX);
    let below = BigInt::new(false, &limbs).unwrap();
    assert_eq!(to_number(below, &mut unlimited()), Ok(f64::MAX));
    assert_eq!(
        compare_number(below, f64::MAX, &mut unlimited()),
        Ok(Some(Ordering::Greater))
    );
}

fn stop_after(mut count: usize) -> impl FnMut() -> Result<(), u8> {
    move || {
        count = count.checked_sub(1).ok_or(47)?;
        Ok(())
    }
}

/// Interrupting any charged conversion step preserves the original error
/// and a fresh conversion may safely reuse the unfinished scratch.
#[test]
fn number_interruption() {
    let mut storage = [0; 32];
    let plan = Integral::new(f64::MAX).unwrap();
    for n in 0..=32 {
        assert_eq!(
            plan.write(&mut storage, &mut stop_after(n)).unwrap_err(),
            Error::Interrupted(47)
        );
        let value = plan.write(&mut storage, &mut unlimited()).unwrap();
        assert_eq!(to_number(value, &mut stop_after(n)), Err(47));
        assert_eq!(compare_number(value, 1.0, &mut stop_after(n)), Err(47));
    }
}

/// Zero and magnitudes above the Number range take one work charge.
/// An unordered comparison with NaN cannot hide a failed charge.
#[test]
fn immediate_rounding_is_metered() {
    let huge = BigInt::new(false, &[1; 33]).unwrap();
    for (integer, rounded, order) in [
        (BigInt::ZERO, 0.0, Ordering::Equal),
        (huge, f64::INFINITY, Ordering::Less),
        (huge.negated(), f64::NEG_INFINITY, Ordering::Greater),
    ] {
        assert_eq!(to_number(integer, &mut stop_after(0)), Err(47));
        assert_eq!(
            compare_number(integer, f64::NAN, &mut stop_after(0)),
            Err(47)
        );
        assert_eq!(
            to_number(integer, &mut stop_after(1)).unwrap().to_bits(),
            rounded.to_bits()
        );
        assert_eq!(
            compare_number(integer, rounded, &mut stop_after(1)),
            Ok(Some(order))
        );
        assert_eq!(
            compare_number(integer, f64::NAN, &mut stop_after(1)),
            Ok(None)
        );
    }
}

fn utf16(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn display(value: BigInt<'_>, radix: u8) -> String {
    let radix = Radix::new(i64::from(radix)).unwrap();
    let mut out = vec![0xffff; format_capacity(value, radix).unwrap()];
    let units = format(value, radix, &mut out, &mut unlimited()).unwrap();
    String::from_utf16(units).unwrap()
}

/// `StringIntegerLiteral` accepts whitespace and signed decimal, but never
/// signs on prefixes, Unicode digits, separators or source suffixes.
#[test]
fn string_grammar() {
    for (input, expected) in [
        ("", "0"),
        ("\u{feff}\r\n\u{3000}", "0"),
        (" -0000 ", "0"),
        ("\u{00a0}+077\u{2028}", "77"),
        ("\u{b}-021\u{c}", "-21"),
        ("0B010", "2"),
        ("0o0010", "8"),
        (" 0XfFaB ", "65451"),
        ("0xffffffffffffffff", "18446744073709551615"),
        (
            "0x100000000000000000000000000000000",
            "340282366920938463463374607431768211456",
        ),
    ] {
        let mut work = vec![u32::MAX; parse_capacity(input.len())];
        let value = run(parse(&utf16(input), &mut work, &mut unlimited())).unwrap();
        assert_eq!(display(value, 10), expected);
        let mut low = 0_u64;
        for &word in value.limbs().iter().take(2).rev() {
            low = (low << 32) | u64::from(word);
        }
        if value.negative() {
            low = low.wrapping_neg();
        }
        assert_eq!(parse_u64(&utf16(input), &mut unlimited()), Ok(low));
    }
    for input in [
        "-",
        "+",
        "+ 0",
        "\u{85}1",
        "\u{180e}1",
        "1\u{200b}",
        "11 2",
        "-0X1",
        "+0b0",
        "-0o7",
        "1e3",
        "1.0",
        ".5",
        "0x",
        "0b2",
        "0o8",
        "0xg",
        "0n",
        "1_0",
        "0xff_ff",
        "NaN",
        "Infinity",
        "９９",
        "٢",
        "1\0",
    ] {
        assert_eq!(
            parse_u64(&utf16(input), &mut unlimited()),
            Err(ParseError::InvalidSyntax)
        );
        assert_eq!(
            run(parse(&utf16(input), &mut [0; 4], &mut unlimited())).unwrap_err(),
            Error::InvalidSyntax,
            "{input:?}"
        );
    }
    assert_eq!(
        run(parse(&[0xd800], &mut [0], &mut unlimited())).unwrap_err(),
        Error::InvalidSyntax
    );
}

/// Every interior UTF-16 unit must be a digit in the specified base.
/// Only source literals may also contain a separator between digits.
#[test]
fn interior_digits() {
    for (prefix, alphabet) in [
        ("0B", "01"),
        ("0o", "01234567"),
        ("", "0123456789"),
        ("0X", "0123456789abcdef"),
    ] {
        let mut input = utf16(&format!("{prefix}1?0n"));
        let suffix = input.len() - 1;
        let base = i128::try_from(alphabet.len()).unwrap();
        let mut words = [0];
        for unit in 0..=u16::MAX {
            input[prefix.len() + 1] = unit;
            let digit = alphabet.bytes().position(|byte| {
                unit == u16::from(byte) || unit == u16::from(byte.to_ascii_uppercase())
            });
            let expected = match digit {
                Some(n) => Ok(base * (base + i128::try_from(n).unwrap())),
                None => Err(Error::InvalidSyntax),
            };
            let string = run(parse(&input[..suffix], &mut words, &mut unlimited()))
                .map(|v| v.as_i128().unwrap());
            assert_eq!(string, expected, "{prefix} U+{unit:04X}");
            let token = literal(&input, &mut words, &mut unlimited()).map(|v| v.as_i128().unwrap());
            let separated = unit == u16::from(b'_');
            assert_eq!(
                token,
                if separated { Ok(base) } else { expected },
                "{prefix} U+{unit:04X}"
            );
        }
    }
}

/// A source lexeme permits interior separators and a mandatory suffix but
/// excludes whitespace, signs, and decimal literals with leading zeros.
#[test]
fn source_grammar() {
    for (token, expected) in [
        ("0n", "0"),
        ("1_2_3n", "123"),
        ("0X00_ab_cdn", "43981"),
        ("0o7_7n", "63"),
        ("0b0_1n", "1"),
        ("18_446_744_073_709_551_616n", "18446744073709551616"),
    ] {
        let mut work = vec![0; parse_capacity(token.len())];
        let value = literal(token.as_bytes(), &mut work, &mut unlimited()).unwrap();
        assert_eq!(display(value, 10), expected);
        let value = literal(&utf16(token), &mut work, &mut unlimited()).unwrap();
        assert_eq!(display(value, 10), expected);
        let mut bytes = vec![0xaa; parse_capacity(token.len()) * 4];
        let count = encode_literal(token.as_bytes(), &mut bytes, &mut unlimited()).unwrap();
        assert_eq!(count, value.limbs().len());
        for (word, &expected) in bytes.as_chunks::<4>().0.iter().zip(value.limbs()) {
            assert_eq!(u32::from_le_bytes(*word), expected);
        }
        assert!(bytes[count * 4..].iter().all(|byte| *byte == 0xaa));
    }
    for token in [
        "", "n", "0", " 1n", "1n ", "+1n", "-1n", "1N", "0xn", "1.0n", "1e2n", "01n", "08n",
        "0_1n", "1__0n", "1_n", "_1n", "0b_1n", "0o8n", "0xfnn",
    ] {
        assert_eq!(
            literal(token.as_bytes(), &mut [0; 4], &mut unlimited()).unwrap_err(),
            Error::InvalidSyntax,
            "{token:?}"
        );
    }
}

/// Bytecode encoding accepts an unaligned byte window, writes canonical
/// little-endian limbs, and safely rejects a short or partial word.
#[test]
fn bytecode_window() {
    let token = b"0x0123_4567_89ab_cdefn";
    let mut bytes = [0xff; 12];
    assert_eq!(
        encode_literal(token, &mut bytes[..4], &mut unlimited()),
        Err(Error::Capacity)
    );
    assert_eq!(
        encode_literal(token, &mut bytes[..9], &mut unlimited()),
        Err(Error::Capacity)
    );
    assert_eq!(
        encode_literal(token, &mut bytes[2..10], &mut stop_after(12)),
        Err(Error::Interrupted(47))
    );
    assert_eq!(
        encode_literal(token, &mut bytes[2..10], &mut unlimited()),
        Ok(2)
    );
    assert_eq!(bytes[2..10], [0xef, 0xcd, 0xab, 0x89, 0x67, 0x45, 0x23, 1]);
}

/// Every supported output base is minimal, lowercase and within its bound.
/// The invalid bases must fail even on zero, before attempting division.
#[test]
fn output_radices() {
    for radix in 0..=u8::MAX {
        if !(2..=36).contains(&radix) {
            assert_eq!(Radix::new(i64::from(radix)), None);
            continue;
        }
        for number in [0_i128, 1, -1, 4000, -4_294_967_296, i128::MIN, i128::MAX] {
            let mut limbs = [0; 4];
            let value = run(parse(
                &utf16(&number.to_string()),
                &mut limbs,
                &mut unlimited(),
            ))
            .unwrap();
            let text = display(value, radix);
            assert_eq!(
                i128::from_str_radix(&text, u32::from(radix)).unwrap(),
                number
            );
            assert_eq!(text, text.to_ascii_lowercase());
            assert!(text == "0" || !text.trim_start_matches('-').starts_with('0'));
        }
    }
}

/// Integral Numbers retain every decimal digit, including hundreds of
/// significant low digits omitted by the Number's shortest representation.
#[test]
fn exact_decimal() {
    let mut words = [0; 32];
    for number in [f64::MAX, -f64::MAX, 1e100, -1e23, 1e20, 1.0] {
        let value = Integral::new(number)
            .unwrap()
            .write(&mut words, &mut unlimited())
            .unwrap();
        let digits = display(value, 10);
        assert_eq!(digits, format!("{number:.0}"));
        let mut copy = [0; 32];
        let parsed = run(parse(&utf16(&digits), &mut copy, &mut unlimited())).unwrap();
        assert_eq!(
            run(value.compare(parsed, &mut unlimited())),
            Ok(Ordering::Equal)
        );
    }
}

/// Short output fails without constructing a value. Every
/// interruption can be retried without assuming zeroed storage.
#[test]
fn text_failures() {
    let input = utf16(" -4294967296 ");
    let mut words = [1; 2];
    let mut out = [3; 11];
    let mut count = 0;
    assert_eq!(
        run(parse(&input, &mut words[..1], &mut unlimited())).unwrap_err(),
        Error::Capacity
    );
    run(parse(&input, &mut words, &mut || {
        count += 1;
        Ok::<(), Infallible>(())
    }))
    .unwrap();
    for n in 0..count {
        assert_eq!(
            run(parse(&input, &mut words, &mut stop_after(n))).unwrap_err(),
            Error::Interrupted(47)
        );
    }
    let value = run(parse(&input, &mut words, &mut stop_after(count))).unwrap();
    assert_eq!(
        format(value, Radix::DECIMAL, &mut out[..10], &mut unlimited()),
        Err(FormatError::Capacity)
    );
    assert_eq!(
        format(BigInt::ZERO, Radix::DECIMAL, &mut [], &mut unlimited()),
        Err(FormatError::Capacity)
    );
    count = 0;
    format(value, Radix::DECIMAL, &mut out, &mut || {
        count += 1;
        Ok::<(), Infallible>(())
    })
    .unwrap();
    for n in 0..count {
        assert_eq!(
            format(value, Radix::DECIMAL, &mut out, &mut stop_after(n)),
            Err(FormatError::Interrupted(47))
        );
    }
    assert_eq!(
        format(value, Radix::DECIMAL, &mut out, &mut stop_after(count)).unwrap(),
        utf16("-4294967296")
    );
    assert_eq!(parse_capacity(usize::MAX), (usize::MAX >> 3) + 1);
}

/// Bounded integer conversion covers both signed endpoints, consumes the
/// complete grammar and never mistakes malformed text for overflow.
#[test]
fn exact_signed_words() {
    for text in ["", "\u{feff}\u{a0}\r\n"] {
        assert_eq!(
            jillclimb_bigint_convert::parse_i128(&utf16(text), &mut unlimited()),
            Ok(Some(0))
        );
    }
    let mut words = [u32::MAX; 4];
    let mut seed = 0xc3a9_2e7e_fb69_88b4_78af_ccde_9402_221f_u128;
    for i in 0..256 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 29;
        let n = match i {
            0 => i128::MIN,
            1 => i128::MAX,
            2 => 0,
            3 => 1,
            4 => -1,
            5 => i128::from(u64::MAX),
            _ => seed.cast_signed(),
        };
        let value = BigInt::from_i128(n, &mut words);
        assert_eq!(value.as_i128(), Some(n));
        assert_eq!(value.negative(), n < 0);
        assert_ne!(value.limbs().last(), Some(&0));
        let decimal = utf16(&n.to_string());
        assert_eq!(
            jillclimb_bigint_convert::parse_i128(&decimal, &mut unlimited()),
            Ok(Some(n))
        );
        for digits in [
            format!("0x{:x}", n.unsigned_abs()),
            format!("0o{:o}", n.unsigned_abs()),
            format!("0B{:b}", n.unsigned_abs()),
        ] {
            assert_eq!(
                jillclimb_bigint_convert::parse_i128(&utf16(&digits), &mut unlimited()),
                Ok(n.checked_abs())
            );
        }
    }
    for text in [
        "170141183460469231731687303715884105728",
        "-170141183460469231731687303715884105729",
        "0x100000000000000000000000000000000",
        "0x100000000000000000000000000000000abcd",
    ] {
        let input = utf16(text);
        assert_eq!(
            jillclimb_bigint_convert::parse_i128(&input, &mut unlimited()),
            Ok(None)
        );
        let mut storage = vec![0; parse_capacity(input.len())];
        assert_eq!(
            run(parse(&input, &mut storage, &mut unlimited()))
                .unwrap()
                .as_i128(),
            None
        );
        let mut bad = input;
        bad.push(0xd800);
        assert_eq!(
            jillclimb_bigint_convert::parse_i128(&bad, &mut unlimited()),
            Err(ParseError::InvalidSyntax)
        );
    }
}

/// Dropping high bits or exceeding the signed range cannot skip an invalid
/// trailing digit or the caller's meter, even while trimming whitespace.
#[test]
fn bounded_input_is_metered_through_the_last_digit() {
    for (text, ticks, low, signed) in [
        (" \t", 3, Ok(0), Ok(Some(0))),
        (
            "\u{feff}- ",
            3,
            Err(ParseError::InvalidSyntax),
            Err(ParseError::InvalidSyntax),
        ),
        (
            " 0X100000000000000000000000000000001\n",
            36,
            Ok(1),
            Ok(None),
        ),
        (
            " 0X100000000000000000000000000000001!\n",
            37,
            Err(ParseError::InvalidSyntax),
            Err(ParseError::InvalidSyntax),
        ),
    ] {
        let units = utf16(text);
        for n in 0..ticks {
            assert_eq!(
                parse_u64(&units, &mut stop_after(n)),
                Err(ParseError::Interrupted(47))
            );
            assert_eq!(
                jillclimb_bigint_convert::parse_i128(&units, &mut stop_after(n)),
                Err(ParseError::Interrupted(47))
            );
        }
        assert_eq!(parse_u64(&units, &mut stop_after(ticks)), low);
        assert_eq!(
            jillclimb_bigint_convert::parse_i128(&units, &mut stop_after(ticks)),
            signed
        );
    }
}

/// Syntax has no nested cause. Meter errors retain their typed payload
/// without displaying the caller's private data.
#[test]
fn bounded_errors_preserve_only_the_meter_cause() {
    use std::error::Error as _;
    let text = utf16("901927!");
    let syntax = parse_u64(&text, &mut unlimited()).unwrap_err();
    assert_eq!(syntax, ParseError::InvalidSyntax);
    assert_eq!(format!("{syntax:?}"), "InvalidSyntax");
    assert_eq!(syntax.to_string(), "invalid BigInt syntax");
    assert!(syntax.source().is_none());

    let stopped =
        jillclimb_bigint_convert::parse_i128(&text, &mut || Err(std::io::Error::other("901927")))
            .unwrap_err();
    assert_eq!(stopped.to_string(), "BigInt operation interrupted");
    assert!(!format!("{stopped:?}").contains("901927"));
    let cause = stopped
        .source()
        .unwrap()
        .downcast_ref::<std::io::Error>()
        .unwrap();
    assert_eq!(cause.to_string(), "901927");
}

/// Arithmetic and conversion failures retain distinct, operand-free
/// diagnostics. An interrupted operation exposes the original typed cause.
#[test]
fn integer_errors_preserve_causes_without_revealing_digits() {
    let secret = BigInt::new(false, &[901_927]).unwrap();
    let huge = BigInt::new(false, &[0, 0, 1]).unwrap();
    let mut messages = std::collections::BTreeSet::new();
    for (error, expected) in [
        (
            run(secret.copy_into(&mut [], &mut unlimited())).unwrap_err(),
            Error::Capacity,
        ),
        (
            jillclimb_bigint::Power::new(secret, huge).err().unwrap(),
            Error::SizeOverflow,
        ),
        (
            jillclimb_bigint::Power::new(secret, secret.negated())
                .err()
                .unwrap(),
            Error::NegativeExponent,
        ),
        (
            jillclimb_bigint::Arithmetic::Divide
                .plan(secret, BigInt::ZERO)
                .err()
                .unwrap(),
            Error::ZeroDivisor,
        ),
        (
            parse_u64(&utf16("901927!"), &mut unlimited())
                .unwrap_err()
                .into(),
            Error::InvalidSyntax,
        ),
    ] {
        assert_eq!(error, expected);
        assert!(std::error::Error::source(&error).is_none());
        let diagnostic = error.to_string();
        assert!(!diagnostic.is_empty());
        assert!(!diagnostic.contains("901927"));
        assert!(messages.insert(diagnostic));
    }
    let stopped = run(secret.copy_into(&mut [0], &mut || Err(std::fmt::Error))).unwrap_err();
    assert_eq!(stopped, Error::Interrupted(std::fmt::Error));
    let cause = std::error::Error::source(&stopped).unwrap();
    assert_eq!(
        cause.downcast_ref::<std::fmt::Error>(),
        Some(&std::fmt::Error)
    );
    let diagnostic = stopped.to_string();
    assert!(!diagnostic.is_empty());
    assert!(!diagnostic.contains("901927"));
    assert!(messages.insert(diagnostic));
}

/// Keep original work errors available without exposing host data in diagnostics.
#[test]
fn format_diagnostics() {
    use std::error::Error as _;
    for error in [
        FormatError::<std::fmt::Error>::Capacity,
        FormatError::SizeOverflow,
    ] {
        assert!(error.source().is_none());
        assert!(!error.to_string().is_empty());
        assert!(!format!("{error:?}").is_empty());
    }
    let stopped = format(BigInt::ZERO, Radix::DECIMAL, &mut [], &mut || {
        Err(std::fmt::Error)
    })
    .unwrap_err();
    assert!(stopped.source().unwrap().is::<std::fmt::Error>());
    assert_eq!(format!("{stopped:?}"), "Interrupted(..)");
    assert_eq!(
        stopped.to_string(),
        Error::Interrupted(std::fmt::Error).to_string()
    );
}
