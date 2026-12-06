#![cfg(test)]
#![forbid(unsafe_code)]

use number_style::{DigitOptions, Grouping, OptionError, Options, Precision, Range};

/// Digit ranges admit only the ECMA-402 endpoints and ordering.
#[test]
fn digit_ranges() {
    let fraction = Range { min: 0, max: 100 };
    let significant = Range { min: 1, max: 21 };
    for precision in [
        Precision::Fraction(fraction),
        Precision::Significant(significant),
        Precision::More {
            fraction,
            significant,
        },
        Precision::Less {
            fraction,
            significant,
        },
    ] {
        for integer in [1, 21] {
            let options = DigitOptions::new(integer, precision, 1).unwrap();
            assert_eq!(options.integer(), integer);
            assert_eq!(options.precision(), precision);
            assert_eq!(options.increment(), 1);
        }
        for integer in [0, 22] {
            assert_eq!(
                DigitOptions::new(integer, precision, 1),
                Err(OptionError::Range)
            );
        }
    }
    for precision in [
        Precision::Fraction(Range { min: 0, max: 101 }),
        Precision::Fraction(Range { min: 3, max: 2 }),
        Precision::Significant(Range { min: 0, max: 1 }),
        Precision::Significant(Range { min: 1, max: 22 }),
    ] {
        assert_eq!(DigitOptions::new(1, precision, 1), Err(OptionError::Range));
    }
    assert_eq!(
        Options::default().digits,
        DigitOptions::new(1, Precision::Fraction(Range { min: 0, max: 3 }), 1).unwrap()
    );
}

/// Non-unit increments require equal fractional bounds and reject
/// significant precision with a different guest exception kind.
#[test]
fn rounding_increments() {
    let range = Range { min: 2, max: 2 };
    for increment in [
        2, 5, 10, 20, 25, 50, 100, 200, 250, 500, 1000, 2000, 2500, 5000,
    ] {
        assert_eq!(
            DigitOptions::new(1, Precision::Fraction(range), increment)
                .unwrap()
                .increment(),
            increment
        );
        assert_eq!(
            DigitOptions::new(1, Precision::Significant(range), increment),
            Err(OptionError::Type)
        );
        assert_eq!(
            DigitOptions::new(1, Precision::Fraction(Range { min: 0, max: 2 }), increment),
            Err(OptionError::Range)
        );
    }
    for increment in [0, 3, 24, 501, 5001] {
        assert_eq!(
            DigitOptions::new(1, Precision::Fraction(range), increment),
            Err(OptionError::Range)
        );
    }
}

/// Min2 changes the threshold only; larger integers still group triples.
#[test]
fn separators() {
    for (digits, automatic, min2) in [
        (0, 0, 0),
        (3, 0, 0),
        (4, 1, 0),
        (5, 1, 1),
        (6, 1, 1),
        (7, 2, 2),
    ] {
        assert_eq!(Grouping::Auto.separators(digits), automatic);
        assert_eq!(Grouping::Always.separators(digits), automatic);
        assert_eq!(Grouping::Min2.separators(digits), min2);
        assert_eq!(Grouping::Off.separators(digits), 0);
    }
    assert_eq!(Grouping::Auto.separators(usize::MAX), (usize::MAX - 1) / 3);
}
