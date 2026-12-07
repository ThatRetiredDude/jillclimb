#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;

use jillclimb_number_localize::{Localized, Part};
use jillclimb_number_round::{Magnitude, WIDTH};
use jillclimb_number_style::{
    CompactDisplay, CurrencyDisplay, CurrencySign, DigitOptions, Grouping, Notation, Options,
    PluralKind, PluralOptions, Precision, Range, RoundingMode, Sign, Style, TrailingZero,
    UnitDisplay,
};
use jillclimb_number_unit::{Currency, Unit, available_units};
use jillclimb_numbering_system::{System, available};
use jillclimb_policy::Fault;

fn spelling(part: Part<'_>) -> String {
    match part {
        Part::Text(text) => text.to_owned(),
        Part::Digits(units) => String::from_utf16(units).unwrap(),
    }
}

fn render(localized: &Localized<'_>) -> String {
    let mut result = String::new();
    localized
        .parts::<Infallible>(|_, value| {
            result.push_str(&spelling(value));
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

/// APIs operating on the binary mathematical value round near ties
/// and large integers without a shortest-decimal intermediate.
#[test]
fn real_values() {
    let options = Options::default();
    let mut digits = [0; WIDTH];
    for (value, expected) in [
        (1.0005, "1"),
        (-1.0005, "-1"),
        (1.0005_f64.next_up(), "1.001"),
        (1e24, "999,999,999,999,999,983,222,784"),
        (-0.0, "0"),
        (f64::from_bits(1), "0"),
    ] {
        let rounded = Localized::real(value, options, &mut digits).unwrap();
        assert_eq!(render(&rounded), expected);
    }
    assert_eq!(format(1.0005, options), "1.001");
    assert_eq!(format(-0.0, options), "-0");
    assert!(Localized::real(f64::INFINITY, options, &mut digits).is_err());
    let precise = Options {
        grouping: Grouping::Off,
        digits: DigitOptions::new(1, Precision::Fraction(Range { min: 100, max: 100 }), 1).unwrap(),
        ..options
    };
    let max = Localized::real(f64::MAX, precise, &mut digits).unwrap();
    assert_eq!(render(&max), format!("{:.100}", f64::MAX));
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
            parts.push((kind, spelling(text)));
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
            assert_eq!(expected.next(), Some((kind, spelling(text).as_str())));
            Ok(())
        })
        .unwrap();
    assert!(expected.next().is_none());
}

/// Currency patterns distinguish accounting parentheses from minus signs.
/// Visible fraction digits affect English singular versus plural selection.
#[test]
fn currency_display() {
    let usd = Currency::parse(&b"USD".map(u16::from)).unwrap();
    let digits = DigitOptions::new(1, Precision::Fraction(Range { min: 2, max: 2 }), 1).unwrap();
    let options = |display| Options {
        style: Style::Currency {
            code: usd,
            display,
            sign: CurrencySign::Accounting,
        },
        digits,
        ..Options::default()
    };
    assert_eq!(format(-0.0, options(CurrencyDisplay::Symbol)), "($0.00)");
    assert_eq!(
        format(-10.0, options(CurrencyDisplay::Code)),
        "(USD\u{a0}10.00)"
    );
    let names = options(CurrencyDisplay::Name);
    assert_eq!(format(-1.0, names), "-1.00 US dollars");
    assert_eq!(
        format(
            1.0,
            Options {
                digits: DigitOptions::default(),
                ..names
            }
        ),
        "1 US dollar"
    );
    let unknown = Options {
        style: Style::Currency {
            code: Currency::parse(&b"zzz".map(u16::from)).unwrap(),
            display: CurrencyDisplay::NarrowSymbol,
            sign: CurrencySign::Standard,
        },
        digits,
        ..Options::default()
    };
    assert_eq!(format(2.0, unknown), "ZZZ\u{a0}2.00");
    assert_eq!(format(f64::NEG_INFINITY, unknown), "-ZZZ∞");
}

fn unit_options(name: &str, display: UnitDisplay) -> Options {
    let unit = Unit::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap();
    Options {
        style: Style::Unit { unit, display },
        ..Options::default()
    }
}

/// Direct and composed ratios preserve pattern spacing and unit boundaries.
#[test]
fn ratios() {
    for (name, width, expected) in [
        ("mile-per-hour", UnitDisplay::Short, "2 mph"),
        ("foot-per-meter", UnitDisplay::Long, "2 feet per meter"),
        ("foot-per-meter", UnitDisplay::Narrow, "2′/m"),
        ("hour-per-second", UnitDisplay::Short, "2 hr/s"),
        ("percent", UnitDisplay::Short, "2%"),
        ("percent-per-second", UnitDisplay::Short, "2%/s"),
    ] {
        assert_eq!(format(2.0, unit_options(name, width)), expected);
    }
    for first in available_units() {
        for last in available_units() {
            let name = format!("{first}-per-{last}");
            for width in [UnitDisplay::Short, UnitDisplay::Narrow, UnitDisplay::Long] {
                let options = unit_options(&name, width);
                for value in [1.0, 2.0] {
                    let mut buffer = [0; WIDTH];
                    let localized = Localized::number(value, options, &mut buffer).unwrap();
                    let mut count = 0;
                    localized
                        .parts::<Infallible>(|kind, label| {
                            if kind == "unit" {
                                count += 1;
                                let label = spelling(label);
                                assert!(!label.is_empty() && !label.starts_with(' '));
                            }
                            Ok(())
                        })
                        .unwrap();
                    assert_eq!(count, 1);
                }
            }
        }
    }
}

/// Digit substitutions include fractional and exponent digits. Supplementary
/// characters and directionality marks must remain valid Unicode.
#[test]
fn digit_alphabets() {
    for name in available() {
        let system = System::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap();
        let options = Options {
            system,
            grouping: Grouping::Off,
            ..Options::default()
        };
        let expected: String = (0..10).rev().map(|n| system.digit(n).unwrap()).collect();
        assert_eq!(format(9_876_543_210.0, options), expected);
    }
    let mut options = Options {
        system: System::Arab,
        ..Options::default()
    };
    assert_eq!(format(-1234.5, options), "\u{61c}-١٬٢٣٤٫٥");
    options.style = Style::Percent;
    assert_eq!(format(0.5, options), "٥٠٪\u{61c}");
    options.style = Style::Decimal;
    options.system = System::Arabext;
    options.notation = Notation::Scientific;
    assert_eq!(format(0.0012, options), "۱٫۲×۱۰^\u{200e}-\u{200e}۳");
    options.system = System::Mathbold;
    assert_eq!(format(1.23e45, options), "𝟏.𝟐𝟑E𝟒𝟓");
}

/// English cardinals distinguish visible fractional zeroes. Ordinals
/// use the rounded mathematical value, even with visible zeroes.
#[test]
fn plural_categories() {
    let mut buffer = [0; WIDTH];
    let mut settings = PluralOptions {
        digits: DigitOptions::new(3, Precision::Fraction(Range { min: 2, max: 2 }), 1).unwrap(),
        ..PluralOptions::default()
    };
    for (n, ordinal) in [
        (1.0, "one"),
        (-2.0, "two"),
        (3.004, "few"),
        (101.001, "one"),
        (112.0, "other"),
        (1013.0, "other"),
        (-123.0, "few"),
        (123.01, "other"),
        (30.0, "other"),
        (0.003, "other"),
        (f64::INFINITY, "other"),
        (f64::NAN, "other"),
    ] {
        let amount = Localized::number(n, settings.numeric(), &mut buffer).unwrap();
        assert_eq!(amount.category(PluralKind::Ordinal), ordinal, "{n}");
        assert_eq!(amount.category(PluralKind::Cardinal), "other");
    }
    settings.mode = RoundingMode::Floor;
    settings.trailing = TrailingZero::StripIfInteger;
    let left = Localized::number(-0.999, settings.numeric(), &mut buffer).unwrap();
    let mut second = [0; WIDTH];
    let right = Localized::number(1.009, settings.numeric(), &mut second).unwrap();
    assert_eq!(left.category(PluralKind::Cardinal), "one");
    assert!(left.same_display::<Infallible>(&right, || Ok(())).unwrap());
}

/// Ordinal selection uses the last two digits of arbitrarily long
/// integers without converting them to a floating-point number.
#[test]
fn large_ordinals() {
    let options = PluralOptions::default().numeric();
    let mut buffer =
        vec![0; jillclimb_number_localize::integer_capacity::<Infallible>(1203, options).unwrap()];
    for (suffix, expected) in [("21", "one"), ("22", "two"), ("13", "other"), ("93", "few")] {
        let input: Vec<_> = format!("{}{suffix}", "1".repeat(1201))
            .encode_utf16()
            .collect();
        let number =
            Localized::integer::<Infallible>(&input, true, options, &mut buffer, || Ok(()))
                .unwrap();
        assert_eq!(number.category(PluralKind::Ordinal), expected);
    }
}

/// Plural selection debits even fractional zeros beyond the significant
/// spelling, and propagates a rejected debit before producing a result.
#[test]
fn visible_digit_cost() {
    let mut output = [0; WIDTH];
    let settings = PluralOptions {
        digits: DigitOptions::new(1, Precision::Fraction(Range { min: 100, max: 100 }), 1).unwrap(),
        ..PluralOptions::default()
    };
    let value = Localized::number(1.0, settings.numeric(), &mut output).unwrap();
    let declined = value.select(settings.selector(), Err);
    assert_eq!(declined, Err(106));
    let category = value
        .select(settings.selector(), |charge| {
            assert_eq!(charge, 106);
            Ok::<_, Infallible>(())
        })
        .unwrap();
    assert_eq!(category.name(), "other");
}
