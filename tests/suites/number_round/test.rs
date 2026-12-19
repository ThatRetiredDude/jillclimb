#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::error::Error;

use jillclimb_number_round::{Invalid, Magnitude, Suffix, WIDTH, integer_capacity};
use jillclimb_number_style::{
    CompactDisplay, DigitOptions, Notation, OptionError, Options, Precision, Range, RoundingMode,
    Style, TrailingZero,
};
use jillclimb_policy::Fault;

/// Signed halfway rounding respects the requested increment instead of
/// treating the final decimal digit as the quotient's parity.
#[test]
fn signed_halfway() {
    let mut bytes = [0; WIDTH];
    let digits = DigitOptions::new(1, Precision::Fraction(Range { min: 2, max: 2 }), 5).unwrap();
    let amount = Magnitude::new(b"125", -1, false).unwrap();
    for (mode, positive, negative) in [
        (RoundingMode::Ceil, true, false),
        (RoundingMode::Floor, false, true),
        (RoundingMode::Expand, true, true),
        (RoundingMode::Trunc, false, false),
        (RoundingMode::HalfCeil, true, false),
        (RoundingMode::HalfFloor, false, true),
        (RoundingMode::HalfExpand, true, true),
        (RoundingMode::HalfTrunc, false, false),
        (RoundingMode::HalfEven, false, false),
    ] {
        let options = Options {
            mode,
            digits,
            ..Options::default()
        };
        for (sign, up) in [(false, positive), (true, negative)] {
            let rounded = amount.round(sign, options, &mut bytes).unwrap();
            let expected: &[u8] = if up { b"15" } else { b"1" };
            assert_eq!(rounded.digits(), expected);
            assert_eq!(rounded.exponent(), -1);
            assert_eq!(rounded.power(), 0);
            assert_eq!(rounded.fraction(), 2);
        }
    }
    let options = Options {
        mode: RoundingMode::HalfEven,
        digits,
        ..Options::default()
    };
    let odd = Magnitude::new(b"175", -1, false).unwrap();
    assert_eq!(
        odd.round(false, options, &mut bytes).unwrap().digits(),
        b"2"
    );
}

/// Every integer correction, including borrows and carries across zeros,
/// agrees with direct rational rounding for this bounded corpus.
#[test]
fn exact_grid() {
    let mut output = [0; WIDTH];
    let precision = Precision::Fraction(Range { min: 0, max: 0 });
    for step in [
        1, 2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000,
    ] {
        let digits = DigitOptions::new(1, precision, step).unwrap();
        let options = Options {
            digits,
            ..Options::default()
        };
        for numerator in (1..250_000_u32).step_by(173) {
            let spelling = numerator.to_string();
            let exponent = i32::try_from(spelling.len()).unwrap() - 2;
            let scaled = Magnitude::new(spelling.as_bytes(), exponent, false)
                .unwrap()
                .round(false, options, &mut output)
                .unwrap();
            let coefficient = std::str::from_utf8(scaled.digits())
                .unwrap()
                .parse::<u32>()
                .unwrap();
            let zeros = scaled.exponent() + 1 - i32::try_from(scaled.digits().len()).unwrap();
            let actual = coefficient * 10_u32.pow(zeros.try_into().unwrap());
            let quantum = 10 * u32::from(step);
            let expected = (numerator + quantum / 2) / quantum * u32::from(step);
            assert_eq!(actual, expected, "{numerator}/10 at increment {step}");
        }
    }
}

/// Rounding can change an engineering, scientific or compact exponent.
#[test]
fn notation_carry() {
    let digits = DigitOptions::new(1, Precision::Significant(Range { min: 3, max: 3 }), 1).unwrap();
    let mut bytes = [0; WIDTH];
    let amount = Magnitude::new(b"9995", 2, false).unwrap();
    for notation in [
        Notation::Scientific,
        Notation::Engineering,
        Notation::Compact(CompactDisplay::Short),
    ] {
        let options = Options {
            notation,
            digits,
            ..Options::default()
        };
        let rounded = amount.round(false, options, &mut bytes).unwrap();
        assert_eq!(rounded.digits(), b"1");
        assert_eq!(rounded.exponent(), 0);
        assert_eq!(rounded.power(), 3);
        assert_eq!(rounded.fraction(), 2);
        let strip = Options {
            trailing: TrailingZero::StripIfInteger,
            ..options
        };
        assert_eq!(
            amount.round(false, strip, &mut bytes).unwrap().fraction(),
            0
        );
    }
}

/// A decision beyond the last guard digit depends only on the presence
/// of a nonzero suffix. The first 412 digits also cover percent scaling.
#[test]
fn widest_fixed() {
    let mut input = [b'0'; WIDTH];
    input[0] = b'1';
    input[WIDTH - 1] = b'5';
    let digits =
        DigitOptions::new(1, Precision::Fraction(Range { min: 100, max: 100 }), 1).unwrap();
    let options = Options {
        style: Style::Percent,
        mode: RoundingMode::HalfEven,
        digits,
        ..Options::default()
    };
    let mut bytes = [0; WIDTH];
    for sticky in [false, true] {
        let amount = Magnitude::new(&input, 308, sticky).unwrap();
        let value = amount.round(false, options, &mut bytes).unwrap();
        assert_eq!(value.exponent(), 310);
        assert_eq!(value.fraction(), 100);
        assert_eq!(value.digits().len(), if sticky { WIDTH - 1 } else { 1 });
        assert_eq!(value.digits().last(), Some(&b'1'));
    }
}

/// Rounding priority compares output magnitudes after any significant
/// carry. Equal magnitudes choose significance for more precision.
#[test]
fn priority() {
    let mut output = [0; WIDTH];
    let fraction = Range { min: 2, max: 2 };
    let significant = Range { min: 1, max: 3 };
    let amount = Magnitude::new(b"1", 0, false).unwrap();
    for (precision, expected) in [
        (
            Precision::More {
                fraction,
                significant,
            },
            0,
        ),
        (
            Precision::Less {
                fraction,
                significant,
            },
            2,
        ),
    ] {
        let digits = DigitOptions::new(1, precision, 1).unwrap();
        let options = Options {
            digits,
            ..Options::default()
        };
        assert_eq!(
            amount
                .round(false, options, &mut output)
                .unwrap()
                .fraction(),
            expected
        );
    }
}

/// Exact integers can carry through thousands of digits. Scientific
/// rounding must also inspect a nonzero digit at the end of a long tie.
#[test]
fn large_integer() {
    let tick = || Ok::<_, Fault<Infallible>>(());
    let mut input = vec![u16::from(b'9'); 2001];
    let mut output = vec![u16::MAX; integer_capacity::<Infallible>(input.len()).unwrap()];
    let options = Options {
        digits: DigitOptions::new(1, Precision::Fraction(Range { min: 0, max: 0 }), 50).unwrap(),
        ..Options::default()
    };
    let amount = Magnitude::integer(&input, tick).unwrap();
    let exact = amount
        .round_into(false, Options::default(), &mut output, tick)
        .unwrap();
    assert_eq!(exact.digits(), input);
    assert_eq!(exact.exponent(), 2000);
    let carry = amount.round_into(true, options, &mut output, tick).unwrap();
    assert_eq!(carry.digits(), [u16::from(b'1')]);
    assert_eq!(carry.exponent(), 2001);

    input.fill(u16::from(b'0'));
    input[..3].copy_from_slice(&b"125".map(u16::from));
    let options = Options {
        notation: Notation::Scientific,
        mode: RoundingMode::HalfEven,
        digits: DigitOptions::new(1, Precision::Significant(Range { min: 2, max: 2 }), 1).unwrap(),
        ..Options::default()
    };
    for (last, digits) in [(b'0', b"12"), (b'1', b"13")] {
        *input.last_mut().unwrap() = u16::from(last);
        let value = Magnitude::integer(&input, tick)
            .unwrap()
            .round_into(false, options, &mut output, tick)
            .unwrap();
        assert_eq!(value.power(), 2000);
        assert_eq!(value.exponent(), 0);
        assert_eq!(value.fraction(), 1);
        assert_eq!(value.digits(), digits.map(u16::from));
    }
}

/// All decimal passes honor the work callback, including the last step.
/// Invalid spellings and insufficient workspace stay outside guest control.
#[test]
fn interrupted_integer() {
    let tick = || Ok::<_, Fault<Infallible>>(());
    for bad in ["", "+1", "01", "3.5", "１２３"] {
        let input = bad.encode_utf16().collect::<Vec<_>>();
        assert!(matches!(
            Magnitude::integer(&input, tick),
            Err(Fault::InvalidState)
        ));
    }
    assert_eq!(
        integer_capacity::<Infallible>(usize::MAX),
        Err(Fault::Overflow)
    );
    let input = b"999999".map(u16::from);
    let value = Magnitude::integer(&input, tick).unwrap();
    assert_eq!(
        value.round_into(false, Options::default(), &mut [], tick),
        Err(Fault::Capacity)
    );
    let options = Options {
        notation: Notation::Scientific,
        ..Options::default()
    };
    let mut output = [0; 16];
    let mut work = 0;
    value
        .round_into(false, options, &mut output, || {
            work += 1;
            tick()
        })
        .unwrap();
    for stop in 0..work {
        let mut remaining = stop;
        let result = value.round_into(false, options, &mut output, || {
            if remaining == 0 {
                return Err(Fault::Cancelled);
            }
            remaining -= 1;
            tick()
        });
        assert_eq!(result, Err(Fault::Cancelled));
    }
}

/// Reject malformed finite prefixes before rounding. Only a full-width
/// prefix may carry a sticky bit. Zero has one spelling and exponent.
#[test]
fn finite_magnitude_boundaries() {
    let digits = [b'1'; WIDTH + 1];
    for (prefix, exponent, sticky) in [
        (&b""[..], 0, false),
        (&digits[..], 0, false),
        (&digits[..WIDTH - 1], 0, true),
        (b"1", -325, false),
        (b"1", 309, false),
        (b"12.5", 1, false),
        (b"01", 0, false),
        (b"0", 1, false),
    ] {
        let error = Magnitude::new(prefix, exponent, sticky).unwrap_err();
        assert_eq!(error, Invalid);
        assert_eq!(error.to_string(), "invalid Intl decimal representation");
        assert!(error.source().is_none());
    }
    let mut output = [0; WIDTH];
    let scientific = Options {
        notation: Notation::Scientific,
        ..Options::default()
    };
    for (digit, exponent) in [(b"0", 0), (b"5", -324), (b"1", 308)] {
        let value = Magnitude::new(digit, exponent, false).unwrap();
        let rounded = value.round(false, scientific, &mut output).unwrap();
        assert_eq!(rounded.digits(), digit);
        assert_eq!(rounded.exponent(), 0);
        assert_eq!(rounded.power(), exponent);
        assert_eq!(rounded.suffix(), Suffix::Exponent(exponent));
    }
}

/// A disallowed increment fails before any incompatibility with significant
/// precision. Both option errors remain distinguishable without input data.
#[test]
fn increment_error_precedence() {
    let precision = Precision::Significant(Range { min: 1, max: 3 });
    let range = DigitOptions::new(1, precision, 3).unwrap_err();
    assert_eq!(range, OptionError::Range);
    assert_eq!(
        range.to_string(),
        "invalid number formatting range or increment"
    );
    let conflict = DigitOptions::new(1, precision, 5).unwrap_err();
    assert_eq!(conflict, OptionError::Type);
    assert_eq!(
        conflict.to_string(),
        "rounding increment requires fraction digits"
    );
    assert_eq!(
        DigitOptions::new(1, precision, 1).unwrap().precision(),
        precision
    );
}

/// Signed rounding across a pattern threshold retains the final label even
/// when the power from `ComputeExponent` did not change.
#[test]
fn compact_signed_pattern() {
    let options = Options {
        locale: jillclimb_number_style::Locale::Spanish,
        mode: RoundingMode::Floor,
        notation: Notation::Compact(CompactDisplay::Long),
        digits: DigitOptions::new(1, Precision::Fraction(Range { min: 0, max: 0 }), 1).unwrap(),
        ..Options::default()
    };
    let mut buf = [0; WIDTH];
    for (power, expected) in [(6, " millones"), (12, " billones")] {
        let value = Magnitude::new(b"96", power, false).unwrap();
        let rounded = value.round(true, options, &mut buf).unwrap();
        assert_eq!(rounded.power(), power);
        assert_eq!(rounded.exponent(), 1);
        let Suffix::Compact(pattern) = rounded.suffix() else {
            panic!("missing compact suffix")
        };
        assert_eq!(
            pattern.label(jillclimb_number_style::PluralCategory::One),
            expected
        );
    }
}
