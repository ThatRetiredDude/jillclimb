//! Date, time, zone and calendar grammar boundaries.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::fmt::Debug;

use jillclimb_civil_time::{OffsetMatch, Time, UtcOffset};
use jillclimb_gregorian::Date;
use jillclimb_temporal_parse::{Goal, Offset, Parsed, calendar, offset, parse, time_zone};

const UNLIMITED: fn(usize) -> Result<(), Infallible> = |_| Ok(());

#[derive(Debug, Eq, PartialEq)]
struct Interrupted(usize);

fn units(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn check(goal: Goal, accepted: &[&str], rejected: &[&str]) {
    for text in accepted {
        assert!(
            parse(&units(text), goal, UNLIMITED).unwrap().is_some(),
            "{text:?}"
        );
    }
    for text in rejected {
        assert!(
            parse(&units(text), goal, UNLIMITED).unwrap().is_none(),
            "{text:?}"
        );
    }
}

fn interrupt_each<T>(
    length: usize,
    min_checks: usize,
    expected: Option<T>,
    read: impl Fn(&mut dyn FnMut(usize) -> Result<(), Interrupted>) -> Result<Option<T>, Interrupted>,
) where
    T: Debug + PartialEq,
{
    let attempt = |stop| {
        let mut checks = 0;
        let result = read(&mut |charge| {
            assert_eq!(charge, if checks == 0 { length } else { 0 });
            checks += 1;
            if checks == stop {
                return Err(Interrupted(checks));
            }
            Ok(())
        });
        (checks, result)
    };

    let (checks, result) = attempt(0);
    assert!(checks >= min_checks);
    assert_eq!(result.unwrap(), expected);
    for stop in 1..=checks {
        assert_eq!(attempt(stop), (stop, Err(Interrupted(stop))));
        let (retried, result) = attempt(0);
        assert_eq!(retried, checks);
        assert_eq!(result.unwrap(), expected);
    }
}

/// Each of date, time and offset independently chooses basic or extended form.
/// Leap seconds clamp to 59 and a fraction belongs only to its own clock.
#[test]
fn precision_and_separators() {
    let input = units("-0004000229t23:12:60,987654321-012345.5[!Europe/London][u-ca=GREGORY]");
    let parsed = parse(&input, Goal::Zoned, UNLIMITED).unwrap().unwrap();
    assert_eq!(parsed.date, Date::new(-400, 2, 29).unwrap());
    assert_eq!(parsed.time.map(Time::nanoseconds), Some(83_579_987_654_321));
    assert_eq!(
        parsed.offset,
        Offset::Numeric(OffsetMatch::Exact(
            UtcOffset::from_nanoseconds(-5_025_500_000_000).unwrap()
        ))
    );
    assert_eq!(parsed.zone, Some(units("Europe/London").as_slice()));
    assert_eq!(parsed.calendar, Some(units("GREGORY").as_slice()));
    let input = units("20000229 01-02:03:04.5");
    let parsed = parse(&input, Goal::Instant, UNLIMITED).unwrap().unwrap();
    assert_eq!(parsed.time.map(Time::nanoseconds), Some(3_600_000_000_000));
    assert_eq!(
        parsed.offset,
        Offset::Numeric(OffsetMatch::Exact(
            UtcOffset::from_nanoseconds(-7_384_500_000_000).unwrap()
        ))
    );
    check(
        Goal::DateTime,
        &[
            "0000-02-29",
            "+0000000101",
            "19700101T13:45:00.1",
            "+999999-12-31t23-23",
        ],
        &[
            "-000000-01-01",
            "−000001-12-30",
            "19000229",
            "1970-0101",
            "197001-01",
            "20000101T24",
            "20000101T13:4512",
            "20000101T1345:12",
            "20000101T01:23.1",
            "20000101T01:23:61",
            "20000101T01:23:45.1234567890",
            "20000101T01:23:45,",
            "20000101T134560-23:59:60",
            "2000-01-01\n",
        ],
    );
}

/// String productions have distinct Z, zone, time and offset requirements.
#[test]
fn productions() {
    let input = units("20000101[+03:20]");
    let parsed = parse(&input, Goal::Zoned, UNLIMITED).unwrap().unwrap();
    assert_eq!(parsed.time, None);
    assert_eq!(parsed.offset, Offset::Absent);
    for goal in [Goal::DateTime, Goal::YearMonth, Goal::MonthDay, Goal::Time] {
        check(
            goal,
            &["19700101T00+00[UTC]"],
            &["19700101T00z", "19700101T00Z[UTC]"],
        );
    }
    check(
        Goal::Instant,
        &["19700101T00z", "19700101T00+23:59", "19700101t00Z[UTC]"],
        &[
            "19700101T00",
            "00:00Z",
            "19700101Z",
            "19700101+00",
            "19700101T00[UTC]",
        ],
    );
    check(
        Goal::Zoned,
        &[
            "19700101[UTC]",
            "19700101T00z[Asia/Kolkata]",
            "19700101T00[UTC]",
        ],
        &[
            "19700101T00z",
            "19700101T00-11",
            "19700101T00[u-ca=iso8601]",
        ],
    );
    check(
        Goal::RelativeTo,
        &["19700101", "19700101T00z[UTC]"],
        &["19700101T00z", "12:23", "--0229"],
    );
    check(
        Goal::Time,
        &["00", "T00", "t00", "23:59:59", "19700101T00"],
        &["19700101", "T0102Z", "12:34z", "00:00.0"],
    );
}

/// Unprefixed clocks reject exactly the valid reduced date interpretations.
#[test]
fn ambiguous_times() {
    check(
        Goal::Time,
        &[
            "0230", "0431", "0000", "235959", "1300", "T0101", "t0122-12", "12:22-11", "0101+00",
            "010203.4",
        ],
        &[
            "0229",
            "1212",
            "010203",
            "1234-05",
            "02-21",
            "1212[UTC]",
            "1212[u-ca=gregory]",
        ],
    );
    check(
        Goal::MonthDay,
        &[
            "0229",
            "02-29",
            "--0229",
            "--02-29",
            "2000-02-29",
            "02-29[u-ca=IsO8601]",
        ],
        &["0230", "0431", "--0229[u-ca=gregory]", "2023-02-29"],
    );
    check(
        Goal::YearMonth,
        &["202406", "2024-06", "2024-06-03[u-ca=chinese]", "-00000201"],
        &["202400", "202413", "0101", "2024-06[u-ca=chinese]"],
    );
}

/// Noncritical unknown annotations are ignored only after validating syntax.
/// Duplicate calendar annotations are allowed only when none is critical.
#[test]
fn annotations() {
    let input = units("19700101[!_Unknown/.Sub+03][u-ca=a-b][u-ca=B][__9-=C-3]");
    let parsed = parse(&input, Goal::DateTime, UNLIMITED).unwrap().unwrap();
    assert_eq!(parsed.calendar, Some(units("a-b").as_slice()));
    check(
        Goal::DateTime,
        &[
            "19700101[!u-ca=Unknown]",
            "19700101[x=Y][x=Y]",
            "19700101[+01]",
        ],
        &[
            "19700101[]",
            "19700101[UTC][UTC]",
            "19700101[Etc//X]",
            "19700101[Region/9Place]",
            "19700101[+010000]",
            "19700101[UTC+]x",
            "19700101[x=y][UTC]",
            "19700101[!x=y]",
            "19700101[U-ca=iso8601]",
            "19700101[x=]",
            "19700101[x=a--b]",
            "19700101[3key=0]",
            "19700101[u-ca=iso8601][!u-ca=iso8601]",
            "19700101[!u-ca=iso8601][u-ca=iso8601]",
            "19700101[x=foo_bar]",
            "19700101[x=-foo]",
            "19700101[x=foo-]",
            "19700101[UTC",
        ],
    );
}

/// Calendar and time-zone extraction preserve names for later resolution.
/// A zone offset containing seconds is invalid even when those seconds are zero.
#[test]
fn extract_identifiers() {
    for (text, expected) in [
        ("Hebrew", Some("Hebrew")),
        ("gregory", Some("gregory")),
        ("10", Some("iso8601")),
        ("0123", Some("iso8601")),
        ("19700101t23z[u-ca=foo]", Some("foo")),
        ("01:02[!a=b]", None),
        ("2024-01[u-ca=gregory]", None),
        ("[u-ca=iso8601]", None),
    ] {
        assert_eq!(
            calendar(&units(text), UNLIMITED).unwrap(),
            expected.map(units).as_deref(),
            "{text}"
        );
    }
    for (text, expected) in [
        ("Etc/GMT+4", Some("Etc/GMT+4")),
        ("+01:02", Some("+01:02")),
        ("-00", Some("-00")),
        ("T12+01", Some("T12+01")),
        ("20000101t12z", Some("UTC")),
        ("20000101t12-0230[u-ca=gregory]", Some("-0230")),
        ("20000101t12+01:00:00[UTC]", Some("UTC")),
        ("0101[!+03]", Some("+03")),
        ("20000101t12z[Unknown]", Some("Unknown")),
        ("+01:00:00", None),
        ("20000101t12+01:00:00", None),
        ("01:02Z", None),
        ("20000101", None),
    ] {
        assert_eq!(
            time_zone(&units(text), UNLIMITED).unwrap(),
            expected.map(units).as_deref(),
            "{text}"
        );
    }
    assert_eq!(
        offset(&units("-23:59:59,999999999")).map(UtcOffset::nanoseconds),
        Some(-86_399_999_999_999)
    );
    assert_eq!(
        offset(&units("+000000.000000001")).map(UtcOffset::nanoseconds),
        Some(1)
    );
    for text in [
        "",
        "Z",
        "+24",
        "+01:02:60",
        "-01.1",
        "−00:00",
        "+12:3456",
        "+1234:56",
    ] {
        assert_eq!(offset(&units(text)), None);
    }
}

/// Meter failures propagate before validation and during long scans, including
/// speculative grammar alternatives. Surrogates and non-ASCII inputs never alias ASCII.
#[test]
fn metering_and_invalid_units() {
    let input = units(&format!("20000101[a={}]", "a".repeat(5000)));
    assert_eq!(parse(&input, Goal::DateTime, Err), Err(input.len()));
    let mut checks = 0;
    assert_eq!(
        calendar(&input, |_| {
            checks += 1;
            if checks == 20 { Err(20) } else { Ok(()) }
        }),
        Err(20)
    );
    assert_eq!(time_zone(&input, |_| Err(1)), Err(1));
    let mut input = units("20000101[UTC]");
    for position in 0..input.len() {
        let saved = input[position];
        for invalid in [0, 0xd800, 0xdfff, saved + 256] {
            input[position] = invalid;
            assert!(parse(&input, Goal::DateTime, UNLIMITED).unwrap().is_none());
        }
        input[position] = saved;
    }
}

/// An interrupted zone, annotation key or value stops all three parsers.
/// Retry must return the explicit calendar and zone after one length charge.
#[test]
fn interrupted_annotation() {
    let utc = units("UTC");
    let gregory = units("gregory");
    let expected = Parsed {
        date: Date::new(2000, 1, 1).unwrap(),
        time: None,
        offset: Offset::Absent,
        zone: Some(&utc),
        calendar: Some(&gregory),
    };
    // At length 202, polls fall on the zone, key and value. At 192,
    // time_zone first polls while trying the bare identifier grammar.
    for (key_len, checks) in [(85, 7), (75, 6)] {
        let key = "a".repeat(key_len);
        let value = "v".repeat(87);
        let input = units(&format!("20000101[UTC][{key}={value}][u-ca=gregory]"));
        interrupt_each(input.len(), checks, Some(expected), |poll| {
            parse(&input, Goal::Zoned, poll)
        });
        interrupt_each(input.len(), checks, Some(gregory.as_slice()), |poll| {
            calendar(&input, poll)
        });
        interrupt_each(input.len(), 7, Some(utc.as_slice()), |poll| {
            time_zone(&input, poll)
        });
    }
}

/// A bare calendar token propagates refusal. An unknown critical annotation
/// invalidates even the implicit UTC zone and fails distinctly on interruption.
#[test]
fn interrupted_alternatives() {
    let name = units(&"x".repeat(64));
    interrupt_each(name.len(), 2, Some(name.as_slice()), |poll| {
        calendar(&name, poll)
    });
    let invalid = units("20000101T12Z[UTC][!x=y]");
    interrupt_each(invalid.len(), 3, None, |poll| time_zone(&invalid, poll));
}

/// Writing seconds, even zero seconds, forbids rounded matching against
/// historical sub-minute offsets. Check every signed minute and both zeroes.
#[test]
fn explicit_seconds_require_exact_matching() {
    for sign in ['-', '+'] {
        for hour in 0..24 {
            for minute in 0..60 {
                let text = format!("1970-01-01T00:00{sign}{hour:02}:{minute:02}");
                let numeric = |suffix: &str| {
                    let input = units(&format!("{text}{suffix}"));
                    let parsed = parse(&input, Goal::Instant, UNLIMITED).unwrap().unwrap();
                    let Offset::Numeric(value) = parsed.offset else {
                        panic!("missing numeric offset")
                    };
                    value
                };
                let rounded = numeric("");
                let exact = numeric(":00");
                assert_eq!(exact.offset(), rounded.offset());
                let historical = numeric(":29").offset();
                assert!(rounded.matches(historical));
                assert!(!exact.matches(historical));
                assert!(!rounded.matches(numeric(":30").offset()));
            }
        }
    }
}
