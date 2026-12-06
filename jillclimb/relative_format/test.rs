//! Relative-time partitions and the distinction between named and numeric forms.
#![forbid(unsafe_code)]
#![cfg(test)]

use std::convert::Infallible;

use number_localize::Part;
use number_round::WIDTH;
use numbering_system::System;
use policy::Fault;
use relative_format::{Relative, Unit};
use relative_style::{Numeric, Options, Style};

fn unit(name: &str) -> &'static Unit {
    Unit::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap()
}

fn parts(
    value: f64,
    name: &str,
    options: Options,
) -> Vec<(&'static str, String, Option<&'static str>)> {
    let mut digits = [0; WIDTH];
    let time = Relative::new(value, unit(name), options, &mut digits).unwrap();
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
    for value in [f64::INFINITY, f64::NEG_INFINITY, f64::NAN] {
        assert!(Relative::new(value, unit("day"), Options::default(), &mut [0; WIDTH]).is_err());
    }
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
    let value = Relative::new(1234.5, unit("year"), Options::default(), &mut digits).unwrap();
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
