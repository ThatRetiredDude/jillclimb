#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;

use number_localize::Localized;
use number_round::{Magnitude, WIDTH};
use number_style::{
    CompactDisplay, DigitOptions, Grouping, Notation, Options, Precision, Range, RoundingMode,
    Sign, Style,
};
use policy::Fault;

fn render(localized: &Localized<'_>) -> String {
    let mut result = String::new();
    localized
        .parts::<Infallible>(|_, value| {
            result.push_str(value);
            Ok(())
        })
        .unwrap();
    result
}

fn format(number: f64, options: Options) -> String {
    let mut output = [0; WIDTH];
    render(&Localized::number(number, options, &mut output).unwrap())
}

/// Number formatting rounds the shortest decimal value, preserving the
/// sign of a negative zero or a negative magnitude rounded to zero.
#[test]
fn english_default() {
    let options = Options::default();
    for (n, expected) in [
        (-0.0, "-0"),
        (-f64::from_bits(1), "-0"),
        (f64::NEG_INFINITY, "-∞"),
        (-f64::NAN, "NaN"),
        (1.2345, "1.235"),
        (12_345_678.999_6, "12,345,679"),
        (1e21, "1,000,000,000,000,000,000,000"),
    ] {
        assert_eq!(format(n, options), expected);
    }
    assert_eq!(format(-f64::MAX, options).len(), 412);
    let mut output = [0; WIDTH];
    let exact = Magnitude::new(b"99999999999999999999", 19, false).unwrap();
    let localized = Localized::decimal(exact, false, options, &mut output).unwrap();
    assert_eq!(render(&localized), "99,999,999,999,999,999,999");
}

/// Integer padding precedes grouping. Fraction padding follows rounding.
#[test]
fn padded_digits() {
    let digits = DigitOptions::new(7, Precision::Fraction(Range { min: 4, max: 4 }), 1).unwrap();
    let options = Options {
        digits,
        grouping: Grouping::Min2,
        sign: Sign::ExceptZero,
        ..Options::default()
    };
    assert_eq!(format(12.25, options), "+0,000,012.2500");
    assert_eq!(format(-0.0, options), "0,000,000.0000");
    let digits =
        DigitOptions::new(21, Precision::Significant(Range { min: 21, max: 21 }), 1).unwrap();
    let options = Options {
        digits,
        grouping: Grouping::Off,
        ..Options::default()
    };
    let expected = format!("{}.{}5{}", "0".repeat(21), "0".repeat(323), "0".repeat(20));
    assert_eq!(format(f64::from_bits(1), options), expected);
}

/// Format parts retain their categories and order, and a failed consumer
/// stops emission without any additional callbacks.
#[test]
fn exponent_and_symbols() {
    let mut output = [0; WIDTH];
    let options = Options {
        notation: Notation::Engineering,
        style: Style::Percent,
        ..Options::default()
    };
    let localized = Localized::number(-1.23e-7, options, &mut output).unwrap();
    let mut parts = Vec::new();
    localized
        .parts::<Infallible>(|kind, text| {
            parts.push((kind, text.to_owned()));
            Ok(())
        })
        .unwrap();
    let observed: Vec<_> = parts
        .iter()
        .map(|(kind, text)| (*kind, text.as_str()))
        .collect();
    assert_eq!(
        observed,
        [
            ("minusSign", "-"),
            ("integer", "12"),
            ("decimal", "."),
            ("fraction", "3"),
            ("exponentSeparator", "E"),
            ("exponentMinusSign", "-"),
            ("exponentInteger", "6"),
            ("percentSign", "%"),
        ]
    );
    let mut count = 0;
    let interrupted = localized.parts::<Infallible>(|_, _| {
        count += 1;
        Err(Fault::Cancelled)
    });
    assert_eq!(interrupted, Err(Fault::Cancelled));
    assert_eq!(count, 1);
    let options = Options {
        notation: Notation::Compact(CompactDisplay::Long),
        ..Options::default()
    };
    assert_eq!(format(2.5e12, options), "2.5 trillion");
}

/// `ComputeExponent` probes the absolute magnitude. `PartitionNumberPattern`
/// then scales and rounds the original signed value with the new exponent.
#[test]
fn exponent_probe() {
    let fixed = Precision::Fraction(Range { min: 0, max: 0 });
    let options = Options {
        notation: Notation::Scientific,
        mode: RoundingMode::Ceil,
        digits: DigitOptions::new(1, fixed, 1).unwrap(),
        ..Options::default()
    };
    assert_eq!(format(-9.5, options), "-0E1");
    let options = Options {
        mode: RoundingMode::HalfExpand,
        digits: DigitOptions::new(1, fixed, 2).unwrap(),
        ..options
    };
    assert_eq!(format(9.5, options), "0E1");
}

/// The percent sign retains its own part type even after a compact suffix.
#[test]
fn compact_percent() {
    let options = Options {
        notation: Notation::Compact(CompactDisplay::Short),
        style: Style::Percent,
        ..Options::default()
    };
    let mut output = [0; WIDTH];
    let localized = Localized::number(10.0, options, &mut output).unwrap();
    let mut expected = [("integer", "1"), ("compact", "K"), ("percentSign", "%")].into_iter();
    localized
        .parts::<Infallible>(|kind, text| {
            assert_eq!(expected.next(), Some((kind, text)));
            Ok(())
        })
        .unwrap();
    assert!(expected.next().is_none());
}
