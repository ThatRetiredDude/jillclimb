//! English duration strings, unit annotations and exact fractions.
#![cfg(test)]
#![forbid(unsafe_code)]

use jillclimb_duration::{Duration, Unit};
use jillclimb_duration_format::{Part, parts};
use jillclimb_duration_style::{Builder, Locale, Options, Style, UnitStyle};
use jillclimb_numbering_system::System;
use jillclimb_policy::Fault;

fn formatter(system: System, style: Style, numeric: Option<Unit>, digits: Option<u8>) -> Options {
    let mut builder = Builder::new(Locale::English, system, false, style);
    for unit in Unit::ALL {
        builder
            .push((Some(unit) == numeric).then_some(UnitStyle::Numeric), None)
            .unwrap();
    }
    builder.finish(digits).unwrap()
}

fn duration(values: &[(Unit, f64)]) -> Duration {
    Duration::new(Unit::ALL.map(|unit| {
        values
            .iter()
            .find(|(u, _)| *u == unit)
            .map_or(0.0, |(_, v)| *v)
    }))
    .unwrap()
}

fn text(part: Part<'_>) -> String {
    match part {
        Part::Text(s) => s.into(),
        Part::Digits(units) => String::from_utf16(units).unwrap(),
    }
}

fn format(options: Options, values: &[(Unit, f64)]) -> String {
    let mut result = String::new();
    parts::<()>(duration(values), options, |_, value, _| {
        result.push_str(&text(value));
        Ok(())
    })
    .unwrap();
    result
}

/// Numeric minutes bridge hours and seconds even if auto would hide
/// zero minutes. Negative zero and the padded digits carry field units.
#[test]
fn numeric_fields() {
    let mut builder = Builder::new(Locale::English, System::Latn, false, Style::Digital);
    for unit in Unit::ALL {
        builder
            .push(None, (unit == Unit::Minute).then_some(false))
            .unwrap();
    }
    let options = builder.finish(Some(1)).unwrap();
    let mut result = Vec::new();
    parts::<()>(
        duration(&[(Unit::Nanosecond, -1.0)]),
        options,
        |kind, value, unit| {
            result.push((kind, text(value), unit));
            Ok(())
        },
    )
    .unwrap();
    assert_eq!(
        result,
        [
            ("minusSign", "-", Some("hour")),
            ("integer", "0", Some("hour")),
            ("literal", ":", None),
            ("integer", "00", Some("minute")),
            ("literal", ":", None),
            ("integer", "00", Some("second")),
            ("decimal", ".", Some("second")),
            ("fraction", "0", Some("second")),
        ]
        .map(|(kind, s, unit)| (kind, s.to_owned(), unit))
    );
    assert_eq!(
        format(options, &[(Unit::Day, -2.0), (Unit::Hour, -1200.0)]),
        "-2 days, 1200:00:00.0"
    );
}

/// Empty and named lists use the same number unit patterns and digit
/// substitutions as Intl.NumberFormat, including astral plane digits.
#[test]
fn labels_and_digits() {
    assert_eq!(format(Options::default(), &[]), "");
    let narrow = formatter(System::Latn, Style::Narrow, None, None);
    assert_eq!(
        format(narrow, &[(Unit::Day, 1.0), (Unit::Second, 2.0)]),
        "1d 2s"
    );
    let bold = formatter(System::Mathbold, Style::Digital, None, None);
    assert_eq!(format(bold, &[(Unit::Second, 1.0)]), "𝟎:𝟎𝟎:𝟎𝟏");
    let long = formatter(System::Latn, Style::Long, Some(Unit::Millisecond), Some(2));
    assert_eq!(
        format(long, &[(Unit::Second, 1.0), (Unit::Microsecond, 9.0)]),
        "1.00 seconds"
    );
    let short = formatter(System::Latn, Style::Short, Some(Unit::Microsecond), None);
    assert_eq!(
        format(
            short,
            &[
                (Unit::Hour, 1.0),
                (Unit::Millisecond, 1216.0),
                (Unit::Nanosecond, 1.0)
            ]
        ),
        "1 hr, 1,216.000001 ms"
    );
}

/// The binary64 value written as 1e24 is exactly 999999999999999983222784.
/// Combining unbalanced fields or grouping standalone integers preserves it.
#[test]
fn unsafe_integer_subseconds() {
    let digital = formatter(System::Latn, Style::Digital, None, None);
    let input = [(Unit::Nanosecond, 1e24)];
    assert_eq!(format(digital, &input), "0:00:999999999999999.983222784");
    assert_eq!(
        format(Options::default(), &input),
        "999,999,999,999,999,983,222,784 ns"
    );
    let short = formatter(System::Latn, Style::Short, Some(Unit::Microsecond), None);
    assert_eq!(
        format(
            short,
            &[(Unit::Millisecond, 2e17), (Unit::Nanosecond, 100.0)]
        ),
        "200,000,000,000,000,000.0001 ms"
    );
}

/// A failing visitor stops at its first fault, including inter-unit
/// separators that do not belong to either number.
#[test]
fn every_part_can_fail() {
    let d = duration(&[(Unit::Year, -1.0), (Unit::Day, -1.0)]);
    let options = Options::default();
    for stop in 1..=8 {
        let mut count = 0;
        let result = parts::<()>(d, options, |_, _, _| {
            count += 1;
            if count == stop {
                Err(Fault::Capacity)
            } else {
                Ok(())
            }
        });
        assert!(matches!(result, Err(Fault::Capacity)));
        assert_eq!(count, stop);
    }
}

/// Each duration field uses its own singular name for every part and
/// selects the matching long English measurement pattern.
#[test]
fn all_field_units() {
    let options = formatter(System::Latn, Style::Long, None, None);
    for unit in Unit::ALL {
        let name = unit.plural().strip_suffix('s').unwrap();
        let mut rendered = String::new();
        parts::<()>(duration(&[(unit, 1.0)]), options, |_, value, field| {
            assert_eq!(field, Some(name));
            rendered.push_str(&text(value));
            Ok(())
        })
        .unwrap();
        assert_eq!(rendered, format!("1 {name}"));
    }
}
