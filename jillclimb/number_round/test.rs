#![cfg(test)]
#![forbid(unsafe_code)]

use number_round::{Magnitude, Rounded, WIDTH};
use number_style::{
    CompactDisplay, DigitOptions, Notation, Options, Precision, Range, RoundingMode, Style,
    TrailingZero,
};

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
            assert_eq!(
                rounded,
                Rounded {
                    digits: expected,
                    exponent: -1,
                    power: 0,
                    fraction: 2
                }
            );
        }
    }
    let options = Options {
        mode: RoundingMode::HalfEven,
        digits,
        ..Options::default()
    };
    let odd = Magnitude::new(b"175", -1, false).unwrap();
    assert_eq!(odd.round(false, options, &mut bytes).unwrap().digits, b"2");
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
            let coefficient = std::str::from_utf8(scaled.digits)
                .unwrap()
                .parse::<u32>()
                .unwrap();
            let zeros = scaled.exponent + 1 - i32::try_from(scaled.digits.len()).unwrap();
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
        assert_eq!(
            amount.round(false, options, &mut bytes).unwrap(),
            Rounded {
                digits: b"1",
                exponent: 0,
                power: 3,
                fraction: 2
            }
        );
        let strip = Options {
            trailing: TrailingZero::StripIfInteger,
            ..options
        };
        assert_eq!(amount.round(false, strip, &mut bytes).unwrap().fraction, 0);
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
        assert_eq!(value.exponent, 310);
        assert_eq!(value.fraction, 100);
        assert_eq!(value.digits.len(), if sticky { WIDTH - 1 } else { 1 });
        assert_eq!(value.digits.last(), Some(&b'1'));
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
            amount.round(false, options, &mut output).unwrap().fraction,
            expected
        );
    }
}
