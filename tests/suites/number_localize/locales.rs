//! Inherited number, scale and measurement patterns.
#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;

use jillclimb_number_localize::{Localized, Part, Source, integer_capacity};
use jillclimb_number_round::WIDTH;
use jillclimb_number_style::{
    CompactDisplay, CurrencyDisplay, CurrencySign, DigitOptions, Grouping, Locale, Notation,
    Options, Precision, Range, Sign, Style, UnitDisplay,
};
use jillclimb_number_unit::{Currency, Unit, available_units};
use jillclimb_numbering_system::System;
use jillclimb_policy::Fault;

fn spelling(part: Part<'_>) -> String {
    match part {
        Part::Text(text) => text.to_owned(),
        Part::Digits(units) => String::from_utf16(units).unwrap(),
    }
}

fn render(number: &Localized<'_>) -> String {
    let mut out = String::new();
    number
        .parts::<Infallible>(|_, part| {
            out.push_str(&spelling(part));
            Ok(())
        })
        .unwrap();
    out
}

fn format(value: f64, options: Options) -> String {
    let mut output = [0; WIDTH];
    render(&Localized::number(value, options, &mut output).unwrap())
}

fn options(locale: Locale) -> Options {
    Options {
        locale,
        ..Options::default()
    }
}

/// Threshold and secondary groups are independent of the primary
/// triplet, digit width and the precision of the input.
#[test]
fn grouping() {
    let mut o = options(Locale::EuropeanPortuguese);
    assert_eq!(format(1234.5, o), "1234,5");
    assert_eq!(format(12345.5, o), "12\u{a0}345,5");
    o.grouping = Grouping::Always;
    assert_eq!(format(1234.5, o), "1\u{a0}234,5");
    o = options(Locale::IndianEnglish);
    assert_eq!(format(12_345_678.5, o), "1,23,45,678.5");
    o.system = System::parse(&b"mathbold".map(u16::from)).unwrap();
    assert_eq!(format(12_345_678.5, o), "𝟏,𝟐𝟑,𝟒𝟓,𝟔𝟕𝟖.𝟓");
    let decimal: Vec<_> = "123456789012345678901234567890123".encode_utf16().collect();
    let mut scratch = vec![0; integer_capacity::<Infallible>(decimal.len(), o).unwrap()];
    let n = Localized::integer::<Infallible>(&decimal, false, o, &mut scratch, || Ok(())).unwrap();
    let text = render(&n);
    let mut groups = text.rsplit(',');
    assert_eq!(groups.next(), Some("𝟏𝟐𝟑"));
    assert!(groups.all(|p| p.chars().count() == 2));
    let fail = n.parts::<Infallible>(|kind, _| {
        if kind == "group" {
            Err(Fault::Cancelled)
        } else {
            Ok(())
        }
    });
    assert_eq!(fail, Err(Fault::Cancelled));
}

/// Each emission can fail, including the final shared part. Do not
/// invoke the visitor again after a failure or mix foreign options.
#[test]
fn range_visitors() {
    let o = Options {
        locale: Locale::German,
        style: Style::Percent,
        sign: Sign::Always,
        system: System::Mathbold,
        ..Options::default()
    };
    let mut first = [0; WIDTH];
    let mut last = [0; WIDTH];
    let left = Localized::number(0.125, o, &mut first).unwrap();
    let right = Localized::number(0.25, o, &mut last).unwrap();
    let mut parts = Vec::new();
    left.range_parts::<Infallible>(&right, |kind, part, source| {
        parts.push((kind, spelling(part), source));
        Ok(())
    })
    .unwrap();
    assert_eq!(parts.first().unwrap().2, Source::Shared);
    assert_eq!(parts.last().unwrap().2, Source::Shared);
    for stop in 0..parts.len() {
        let mut count = 0;
        let result = left.range_parts(&right, |kind, part, source| {
            assert!(count <= stop);
            assert_eq!(parts[count], (kind, spelling(part), source));
            if count == stop {
                return Err(Fault::Host(stop));
            }
            count += 1;
            Ok(())
        });
        assert_eq!(result, Err(Fault::Host(stop)));
        assert_eq!(count, stop);
    }
    let wrong = Localized::number(0.25, Options::default(), &mut last).unwrap();
    assert_eq!(
        left.range_parts::<Infallible>(&wrong, |_, _, _| panic!()),
        Err(Fault::InvalidState),
    );
}

/// Rounding carries into the next local scale. The compact affix
/// describes the coefficient, including visible fractional digits.
#[test]
fn compact() {
    let mut o = options(Locale::German);
    o.notation = Notation::Compact(CompactDisplay::Short);
    assert_eq!(format(100_000.0, o), "100.000");
    assert_eq!(format(1_200_000.0, o), "1,2\u{a0}Mio.");
    o.notation = Notation::Compact(CompactDisplay::Long);
    assert_eq!(format(1e6, o), "1 Million");
    assert_eq!(format(1.2e6, o), "1,2 Millionen");
    o.locale = Locale::Portuguese;
    assert_eq!(format(1.2e6, o), "1,2 milhão");
    o.locale = Locale::EuropeanPortuguese;
    assert_eq!(format(1.2e6, o), "1,2 milhões");
    o.digits = DigitOptions::new(1, Precision::Fraction(Range { min: 0, max: 0 }), 1).unwrap();
    for (locale, value, expected) in [
        (Locale::German, 999_590.0, "1 Million"),
        (Locale::IndianEnglish, 99_600.0, "1\u{202f}lakh"),
        (Locale::Japanese, 9_999.5, "1万"),
        (Locale::Japanese, 1e16, "1京"),
        (Locale::Korean, 9500.0, "1만"),
        (Locale::Chinese, 1e12, "1万亿"),
        (Locale::Taiwan, 1e12, "1兆"),
        (Locale::TraditionalChinese, 1e8, "1億"),
    ] {
        o.locale = locale;
        assert_eq!(format(value, o), expected, "{locale:?}");
    }
}

/// Amounts and names use their own locale pattern, including
/// accounting parentheses and currency-specific grouping.
#[test]
fn currency_and_percent() {
    let usd = Currency::parse(&b"USD".map(u16::from)).unwrap();
    let currency = |display| Style::Currency {
        code: usd,
        display,
        sign: CurrencySign::Accounting,
    };
    let mut o = options(Locale::German);
    o.style = Style::Percent;
    assert_eq!(format(1.555, o), "155,5\u{a0}%");
    o.style = currency(CurrencyDisplay::Symbol);
    assert_eq!(format(-1234.0, o), "-1.234\u{a0}$");
    o.locale = Locale::IndianEnglish;
    assert_eq!(format(-1_234_567.0, o), "($1,234,567)");
    o.locale = Locale::Portuguese;
    assert_eq!(format(-1234.0, o), "-US$\u{a0}1.234");
    o.locale = Locale::EuropeanPortuguese;
    assert_eq!(format(-1234.0, o), "(1234\u{a0}US$)");
    o.style = currency(CurrencyDisplay::Name);
    o.locale = Locale::Japanese;
    assert_eq!(format(-1234.0, o), "-1,234米ドル");
    o.locale = Locale::Taiwan;
    assert_eq!(format(f64::NAN, o), "非數值 美元");
    o.locale = Locale::German;
    o.notation = Notation::Compact(CompactDisplay::Long);
    assert_eq!(format(1e6, o), "1 Million US-Dollar");
    o.style = currency(CurrencyDisplay::Code);
    // GetNotationSubPattern uses the requested width for codes too.
    assert_eq!(format(1e6, o), "1 Million\u{a0}USD");
    o.notation = Notation::Compact(CompactDisplay::Short);
    assert_eq!(format(1e6, o), "1\u{a0}Mio.\u{a0}USD");
    o.locale = Locale::English;
    o.style = currency(CurrencyDisplay::Symbol);
    assert_eq!(format(-100.0, o), "($100)");
    assert_eq!(format(-1e6, o), "($1M)");
    o.system = System::Arab;
    assert_eq!(format(-1e6, o), "\u{61c}-$١M");
    o.system = System::Latn;
    o.locale = Locale::IndianEnglish;
    assert_eq!(format(-1e17, o), "($100,000LCr)");
    o.notation = Notation::Compact(CompactDisplay::Long);
    assert_eq!(format(-1e17, o), "($100,000\u{202f}lakh\u{202f}crore)");
    o.locale = Locale::English;
    o.style = Style::Currency {
        code: Currency::parse(&b"XCG".map(u16::from)).unwrap(),
        display: CurrencyDisplay::Symbol,
        sign: CurrencySign::Standard,
    };
    assert_eq!(format(1.0, o), "Cg.\u{a0}1");
}

/// Arabic decimal patterns can override one directional mark without
/// overriding the other sign or the extended Arabic numbering system.
#[test]
fn sign_marks() {
    let mut o = options(Locale::Korean);
    o.system = System::Arab;
    assert_eq!(format(-2.0, o), "\u{200f}-٢");
    o.locale = Locale::Taiwan;
    assert_eq!(format(-2.0, o), "-٢");
    o.sign = Sign::Always;
    assert_eq!(format(2.0, o), "\u{61c}+٢");
    o.system = System::Arabext;
    assert_eq!(format(2.0, o), "+\u{200e}۲");
    o = options(Locale::IndianEnglish);
    o.system = System::Arab;
    o.style = Style::Percent;
    assert_eq!(format(12345.67, o), "١٬٢٣٤٬٥٦٧٪\u{61c}");
}

/// Measurements can surround both the signed number and the scale.
/// Whitespace at either edge is a literal with its own position.
#[test]
fn signed_measurements() {
    let mut o = options(Locale::Japanese);
    let styles = |name: &str| Style::Unit {
        unit: Unit::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap(),
        display: UnitDisplay::Long,
    };
    o.style = styles("celsius");
    let mut scratch = [0; WIDTH];
    let n = Localized::number(-2.0, o, &mut scratch).unwrap();
    let mut expected = [
        ("unit", "摂氏"),
        ("literal", " "),
        ("minusSign", "-"),
        ("integer", "2"),
        ("literal", " "),
        ("unit", "度"),
    ]
    .into_iter();
    n.parts::<Infallible>(|kind, part| {
        assert_eq!(expected.next(), Some((kind, spelling(part).as_str())));
        Ok(())
    })
    .unwrap();
    assert!(expected.next().is_none());
    assert_eq!((n.range_separator(), n.approximately_sign()), ("～", "約"));
    o.style = styles("mile-per-hour");
    assert_eq!(format(-2.0, o), "時速 -2 マイル");
    o.locale = Locale::Korean;
    o.style = styles("celsius-per-hour");
    assert_eq!(format(-2.0, o), "시간당 섭씨 -2도");
    o.locale = Locale::TraditionalChinese;
    assert_eq!(format(-2.0, o), "每小時 攝氏 -2 度");
    o.locale = Locale::German;
    o.style = styles("kilogram-per-day");
    assert_eq!(format(-2.0, o), "-2 Kilogramm pro Tag");
}

/// Every sanctioned ratio fits the generated buffer in all three
/// widths, with no empty parts or whitespace at the edges of labels.
#[test]
fn all_ratios() {
    for &locale in Locale::ALL {
        for first in available_units() {
            for last in available_units() {
                let name = format!("{first}-per-{last}");
                let unit = Unit::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap();
                for display in [UnitDisplay::Short, UnitDisplay::Narrow, UnitDisplay::Long] {
                    let o = Options {
                        style: Style::Unit { unit, display },
                        ..options(locale)
                    };
                    for value in [1.0, 2.0] {
                        let mut buffer = [0; WIDTH];
                        let n = Localized::number(value, o, &mut buffer).unwrap();
                        let mut count = 0;
                        n.parts::<Infallible>(|kind, value| {
                            if let Part::Text(label) = value {
                                assert!(!label.is_empty());
                                if kind == "unit" {
                                    assert_eq!(label, label.trim());
                                    count += 1;
                                }
                            }
                            Ok(())
                        })
                        .unwrap();
                        assert!(matches!(count, 1 | 2));
                    }
                }
            }
        }
    }
}

/// Spanish omits grouping in four-digit numbers and distinguishes a
/// compact singular million. US English retains the original patterns.
#[test]
fn spanish_and_us() {
    let mut o = options(Locale::Spanish);
    assert_eq!(format(1234.5, o), "1234,5");
    assert_eq!(format(12345.5, o), "12.345,5");
    o.notation = Notation::Compact(CompactDisplay::Long);
    assert_eq!(format(1e6, o), "1 millón");
    assert_eq!(format(2e6, o), "2 millones");
    assert_eq!(format(1e7, o), "10 millones");
    o.notation = Notation::Compact(CompactDisplay::Short);
    assert_eq!(format(1e9, o), "1000\u{a0}M");
    assert_eq!(format(1e10, o), "10\u{a0}mil\u{a0}M");
    o = options(Locale::AmericanEnglish);
    assert_eq!(format(-1234.5, o), "-1,234.5");
}
