//! Relative-time partitions and the distinction between named and numeric forms.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use jillclimb_number_localize::Part;
use jillclimb_number_round::WIDTH;
use jillclimb_numbering_system::System;
use jillclimb_policy::Fault;
use jillclimb_relative_format::{Finite, Relative, Unit};
use jillclimb_relative_style::{Locale, Numeric, Options, Style};

fn unit(name: &str) -> &'static Unit {
    Unit::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap()
}

fn parts(
    value: f64,
    name: &str,
    options: Options,
) -> Vec<(&'static str, String, Option<&'static str>)> {
    let mut digits = [0; WIDTH];
    let time = Relative::new::<Infallible>(
        Finite::new(value).unwrap(),
        unit(name),
        options,
        &mut digits,
        |_| Ok(()),
    )
    .unwrap();
    let mut parts = Vec::new();
    time.parts::<Infallible>(|kind, part, unit| {
        let text = match part {
            Part::Text(s) => s.to_owned(),
            Part::Digits(s) => String::from_utf16(s).unwrap(),
        };
        parts.push((kind, text, unit));
        Ok(())
    })
    .unwrap();
    parts
}

fn text(value: f64, name: &str, options: Options) -> String {
    parts(value, name, options)
        .into_iter()
        .map(|(_, text, _)| text)
        .collect()
}

/// Lookup uses the exact value. Only the numeric path rounds the plural
/// operands and distinguishes negative zero from positive zero.
#[test]
fn numeric_and_named() {
    let always = Options::default();
    let auto = Options {
        numeric: Numeric::Auto,
        ..always
    };
    assert_eq!(text(-0.0, "days", always), "0 days ago");
    assert_eq!(text(0.0, "days", always), "in 0 days");
    assert_eq!(
        parts(-0.0, "day", auto),
        [("literal", "today".to_owned(), None)]
    );
    assert_eq!(text(-1.0, "quarter", auto), "last quarter");
    assert_eq!(text(-1.0001, "quarter", auto), "1 quarter ago");
    assert_eq!(text(1.0005, "quarter", always), "in 1 quarter");
    assert_eq!(
        text(f64::next_up(1.0005), "quarter", always),
        "in 1.001 quarters"
    );
    assert_eq!(text(-1.0005, "quarter", always), "1 quarter ago");
    assert_eq!(text(-0.0005, "quarter", always), "0.001 quarters ago");
    assert_eq!(text(1.0625, "quarter", always), "in 1.063 quarters");
    assert_eq!(
        text(1e24, "hour", always),
        "in 999,999,999,999,999,983,222,784 hours"
    );
    assert_eq!(text(-f64::MIN_POSITIVE, "second", auto), "0 seconds ago");
    let largest = text(f64::MAX, "hour", always);
    assert_eq!(largest.chars().filter(char::is_ascii_digit).count(), 309);
}

/// Every width accepts all eight units and their plural spellings.
#[test]
fn date_fields() {
    for (name, short, narrow, zero) in [
        ("second", " sec.", "s", "now"),
        ("minute", " min.", "m", "this minute"),
        ("hour", " hr.", "h", "this hour"),
        ("day", " days", "d", "today"),
        ("week", " wk.", "w", "this wk."),
        ("month", " mo.", "mo", "this mo."),
        ("quarter", " qtrs.", "q", "this qtr."),
        ("year", " yr.", "y", "this yr."),
    ] {
        let plural = format!("{name}s");
        let mut options = Options::default();
        assert_eq!(text(1.0, &plural, options), format!("in 1 {name}"));
        assert_eq!(text(2.0, name, options), format!("in 2 {plural}"));
        for (style, label) in [(Style::Short, short), (Style::Narrow, narrow)] {
            options.style = style;
            options.numeric = Numeric::Auto;
            assert_eq!(text(2.0, &plural, options), format!("in 2{label}"));
            assert_eq!(text(-2.0, name, options), format!("2{label} ago"));
            assert_eq!(text(-0.0, &plural, options), zero);
        }
    }
    for bad in [
        "",
        "s",
        "dayss",
        "Day",
        "years ",
        "millisecond",
        "era",
        "day-short",
    ] {
        assert!(Unit::parse(&bad.encode_utf16().collect::<Vec<_>>()).is_none());
    }
    assert!(Unit::parse(&[0xd800]).is_none());
}

/// Only the localized numeric parts carry a singular unit, including
/// separators and supplementary-plane digits.
#[test]
fn digits() {
    let mut options = Options {
        system: System::Mathbold,
        ..Options::default()
    };
    assert_eq!(
        parts(1234.5, "minutes", options),
        [
            ("literal", "in ".to_owned(), None),
            ("integer", "𝟏".to_owned(), Some("minute")),
            ("group", ",".to_owned(), Some("minute")),
            ("integer", "𝟐𝟑𝟒".to_owned(), Some("minute")),
            ("decimal", ".".to_owned(), Some("minute")),
            ("fraction", "𝟓".to_owned(), Some("minute")),
            ("literal", " minutes".to_owned(), None),
        ]
    );
    options.system = System::Arab;
    assert_eq!(text(-1234.5, "minutes", options), "١٬٢٣٤٫٥ minutes ago");
}

/// A failing sink stops the visitor on the first fault, including
/// faults between two numeric fields.
#[test]
fn failed_output() {
    let mut digits = [0; WIDTH];
    let value = Relative::new::<Infallible>(
        Finite::new(1234.5).unwrap(),
        unit("year"),
        Options::default(),
        &mut digits,
        |_| Ok(()),
    )
    .unwrap();
    for stop in 1..=7 {
        let mut calls = 0;
        let result = value.parts::<Infallible>(|_, _, _| {
            calls += 1;
            if calls == stop {
                Err(Fault::Capacity)
            } else {
                Ok(())
            }
        });
        assert_eq!(result, Err(Fault::Capacity));
        assert_eq!(calls, stop);
    }
}

/// Named offsets, the direction and grammatical number come from the
/// same locale family as the rounded decimal and its grouping rules.
#[test]
fn locale_families() {
    for (locale, tomorrow, next) in [
        (Locale::German, "morgen", "in 2 Tagen"),
        (Locale::English, "tomorrow", "in 2 days"),
        (Locale::IndianEnglish, "tomorrow", "in 2 days"),
        (Locale::AmericanEnglish, "tomorrow", "in 2 days"),
        (Locale::Spanish, "mañana", "dentro de 2 días"),
        (Locale::Japanese, "明日", "2 日後"),
        (Locale::Korean, "내일", "2일 후"),
        (Locale::Portuguese, "amanhã", "em 2 dias"),
        (Locale::EuropeanPortuguese, "amanhã", "dentro de 2 dias"),
        (Locale::Chinese, "明天", "2天后"),
        (Locale::TraditionalChinese, "明天", "2 天後"),
        (Locale::Taiwan, "明天", "2 天後"),
    ] {
        let options = Options {
            locale,
            ..Options::default()
        };
        let auto = Options {
            numeric: Numeric::Auto,
            ..options
        };
        assert_eq!(
            parts(1.0, "days", auto),
            [("literal", tomorrow.to_owned(), None)]
        );
        assert_eq!(text(2.0, "days", options), next);
        assert_eq!(text(2.0001, "days", auto), next);
    }
    for (locale, amount, expected) in [
        (Locale::Portuguese, -1.25, "há 1,25 dia"),
        (Locale::EuropeanPortuguese, -1.25, "há 1,25 dias"),
        (Locale::German, -0.0, "vor 0 Tagen"),
        (Locale::Spanish, -1.0, "hace 1 día"),
        (Locale::IndianEnglish, 1_234_567.0, "in 12,34,567 days"),
    ] {
        let options = Options {
            locale,
            ..Options::default()
        };
        assert_eq!(text(amount, "day", options), expected);
    }
}

/// A plural computation propagates cancellation without producing output.
/// Named offsets do not need to round or select a plural.
#[test]
fn failed_selection() {
    let options = Options {
        locale: Locale::German,
        numeric: Numeric::Auto,
        ..Options::default()
    };
    let mut digits = [0; WIDTH];
    let stop = |_| Err(Fault::<Infallible>::Cancelled);
    Relative::new(
        Finite::new(2.0).unwrap(),
        unit("day"),
        options,
        &mut digits,
        stop,
    )
    .unwrap();
    assert!(matches!(
        Relative::new(
            Finite::new(2.0001).unwrap(),
            unit("day"),
            options,
            &mut digits,
            stop
        ),
        Err(Fault::Cancelled)
    ));
    // An inflected literal still depends on metered plural selection.
    let options = Options {
        locale: Locale::Arabic,
        ..Options::default()
    };
    assert!(matches!(
        Relative::new(
            Finite::new(2.0).unwrap(),
            unit("year"),
            options,
            &mut digits,
            stop
        ),
        Err(Fault::Cancelled)
    ));
}

/// Polish distinguishes integral, fractional and teen forms. Both Serbian
/// scripts classify the rounded fraction and retain independent affixes.
#[test]
fn slavic_cardinals() {
    for (locale, value, expected) in [
        (Locale::Polish, -1.0, "1 miesiąc temu"),
        (Locale::Polish, -2.0, "2 miesiące temu"),
        (Locale::Polish, -12.0, "12 miesięcy temu"),
        (Locale::Polish, -22.0, "22 miesiące temu"),
        (Locale::Polish, -0.0, "0 miesięcy temu"),
        (Locale::Polish, -1.125, "1,125 miesiąca temu"),
        (Locale::Polish, -1000.0, "1000 miesięcy temu"),
        (Locale::Serbian, -2.0, "пре 2 месеца"),
        (Locale::Serbian, -12.0, "пре 12 месеци"),
        (Locale::LatinSerbian, -2.0001, "pre 2 meseca"),
        (Locale::LatinSerbian, -1.125, "pre 1,125 meseci"),
    ] {
        let options = Options {
            locale,
            ..Options::default()
        };
        assert_eq!(text(value, "month", options), expected);
    }
}
