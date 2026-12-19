#![forbid(unsafe_code)]
#![cfg(test)]

use jillclimb_temporal::{
    Calendar, Date, DateTime, FractionDigits, Instant, MinuteOffset, NS_PER_DAY, Slots, Temporal,
    Time, UtcOffset, Zone,
};
use jillclimb_temporal_format::{
    Display, Fraction, MAX_UNITS, Offset, Options, Precision, ZoneId, format,
};

fn text(slots: Slots, options: Options) -> String {
    let mut scratch = [0xffff; MAX_UNITS];
    let units = format(Temporal::new(slots).unwrap(), options, &mut scratch).unwrap();
    let value = String::from_utf16(units).unwrap();
    assert!(scratch[value.len()..].iter().all(|&u| u == 0xffff));
    value
}

fn zone(name: &str) -> Zone {
    Zone::parse(&name.encode_utf16().collect::<Vec<_>>()).unwrap()
}

/// Automatic precision keeps leading zeros and omits a zero fraction.
#[test]
fn automatic_fraction() {
    for (nanos, expected) in [
        (0, ""),
        (1, ".000000001"),
        (40_002_000, ".040002"),
        (500_000_000, ".5"),
        (999_999_999, ".999999999"),
    ] {
        assert_eq!(Fraction::new(nanos, None).unwrap().to_string(), expected);
    }
}

/// Fixed precision truncates without rounding and preserves zero digits.
#[test]
fn fixed_fraction() {
    for precision in 0..=9_u8 {
        for nanos in [0, 1, 12_345_600, 999_999_999] {
            let mut expected = format!(".{nanos:09}");
            if precision == 0 {
                expected.clear();
            } else {
                expected.truncate(usize::from(precision) + 1);
            }
            let fraction = Fraction::new(
                nanos,
                Some(FractionDigits::from_number(f64::from(precision)).unwrap()),
            )
            .unwrap();
            assert_eq!(fraction.to_string(), expected);
        }
    }
}

/// A malformed fraction never reaches a formatter.
#[test]
fn invalid_fraction() {
    assert!(Fraction::new(1_000_000_000, Some(FractionDigits::SECOND)).is_none());
    assert!(Fraction::new(u32::MAX, None).is_none());
    assert!(FractionDigits::from_number(10.0).is_none());
    assert!(FractionDigits::from_number(f64::from(u8::MAX)).is_none());
}

/// ISO years outside the four-digit interval take a sign and six digits.
#[test]
fn iso_years() {
    for (year, expected) in [
        (-10_000, "-010000-03-09"),
        (-1, "-000001-03-09"),
        (0, "0000-03-09"),
        (9999, "9999-03-09"),
        (10_000, "+010000-03-09"),
    ] {
        let date = Date::new(year, 3, 9).unwrap();
        assert_eq!(
            text(Slots::PlainDate(date, Calendar::Iso), Options::default()),
            expected
        );
    }
}

/// A non-ISO partial date keeps its entire reference date even if the
/// calendar annotation is hidden.
#[test]
fn partial_dates() {
    let date = Date::new(2000, 2, 29).unwrap();
    for (calendar, display, suffix) in [
        (Calendar::Iso, Display::Auto, ""),
        (Calendar::Iso, Display::Never, ""),
        (Calendar::Iso, Display::Always, "[u-ca=iso8601]"),
        (Calendar::Iso, Display::Critical, "[!u-ca=iso8601]"),
        (Calendar::Gregory, Display::Never, ""),
        (Calendar::Gregory, Display::Auto, "[u-ca=gregory]"),
        (Calendar::Gregory, Display::Always, "[u-ca=gregory]"),
        (Calendar::Gregory, Display::Critical, "[!u-ca=gregory]"),
    ] {
        let options = Options {
            calendar: display,
            ..Options::default()
        };
        let full = format!("2000-02-29{suffix}");
        let short = calendar == Calendar::Iso && suffix.is_empty();
        let month = text(Slots::PlainYearMonth(date, calendar), options);
        let day = text(Slots::PlainMonthDay(date, calendar), options);
        assert_eq!(month, if short { "2000-02" } else { &full });
        assert_eq!(day, if short { "02-29" } else { &full });
        assert_eq!(text(Slots::PlainDate(date, calendar), options), full);
    }
}

/// Minute precision omits the seconds, and a calendar appears only on
/// date-bearing values.
#[test]
fn wall_time() {
    let dt = DateTime {
        date: Date::new(1, 1, 2).unwrap(),
        time: Time::new([3, 4, 5, 6, 70, 0]).unwrap(),
    };
    for (precision, expected) in [
        (Precision::Minute, "03:04"),
        (Precision::Digits(FractionDigits::SECOND), "03:04:05"),
        (
            Precision::Digits(FractionDigits::MILLISECOND),
            "03:04:05.006",
        ),
        (
            Precision::Digits(FractionDigits::NANOSECOND),
            "03:04:05.006070000",
        ),
        (Precision::Auto, "03:04:05.00607"),
    ] {
        let options = Options {
            precision,
            calendar: Display::Critical,
            ..Options::default()
        };
        assert_eq!(text(Slots::PlainTime(dt.time), options), expected);
        assert_eq!(
            text(Slots::PlainDateTime(dt, Calendar::Iso), options),
            format!("0001-01-02T{expected}[!u-ca=iso8601]")
        );
    }
}

/// Instants with an explicitly supplied UTC zone end in a numeric offset.
#[test]
fn instant_zones() {
    let instant = Slots::Instant(Instant::new(-1).unwrap());
    for (instant_zone, expected) in [
        (None, "1969-12-31T23:59:59.999999999Z"),
        (Some(Zone::UTC), "1969-12-31T23:59:59.999999999+00:00"),
        (Zone::offset(330), "1970-01-01T05:29:59.999999999+05:30"),
        (Zone::offset(-45), "1969-12-31T23:14:59.999999999-00:45"),
    ] {
        let options = Options {
            instant_zone,
            offset: false,
            ..Options::default()
        };
        assert_eq!(text(instant, options), expected);
    }
}

/// The numeric offset and the zone and calendar annotations have
/// independent controls. A named alias retains its own spelling.
#[test]
fn zone_annotations() {
    let epoch = Instant::new(0).unwrap();
    let zoned = Slots::ZonedDateTime(epoch, zone("US/eastern"), Calendar::Gregory);
    assert_eq!(
        text(zoned, Options::default()),
        "1969-12-31T19:00:00-05:00[US/Eastern][u-ca=gregory]"
    );
    let options = Options {
        precision: Precision::Minute,
        offset: false,
        time_zone: Display::Critical,
        calendar: Display::Critical,
        ..Options::default()
    };
    assert_eq!(
        text(zoned, options),
        "1969-12-31T19:00[!US/Eastern][!u-ca=gregory]"
    );
    let hidden = Options {
        offset: true,
        time_zone: Display::Never,
        calendar: Display::Never,
        ..options
    };
    assert_eq!(text(zoned, hidden), "1969-12-31T19:00-05:00");
    let utc = Slots::ZonedDateTime(epoch, Zone::UTC, Calendar::Iso);
    let fixed = Slots::ZonedDateTime(epoch, Zone::offset(0).unwrap(), Calendar::Iso);
    assert_eq!(
        text(utc, Options::default()),
        "1970-01-01T00:00:00+00:00[UTC]"
    );
    assert_eq!(
        text(fixed, Options::default()),
        "1970-01-01T00:00:00+00:00[+00:00]"
    );
}

/// Historical offsets keep exact wall seconds while their numeric suffix
/// rounds to the nearest minute, including a negative half-minute tie.
#[test]
fn historical_offsets() {
    for (name, epoch_ns, expected) in [
        ("Africa/Monrovia", 0, "1969-12-31T23:15:30-00:45"),
        (
            "Europe/Paris",
            -2_208_988_800_000_000_000,
            "1900-01-01T00:09:21+00:09",
        ),
    ] {
        let zone = zone(name);
        let instant = Instant::new(epoch_ns).unwrap();
        let options = Options {
            instant_zone: Some(zone),
            ..Options::default()
        };
        assert_eq!(text(Slots::Instant(instant), options), expected);
        let zoned = Slots::ZonedDateTime(instant, zone, Calendar::Iso);
        assert_eq!(text(zoned, options), format!("{expected}[{name}]"));
    }
}

/// Standalone offsets preserve sub-minute precision and reject a full day.
#[test]
fn exact_offsets() {
    for (ns, expected) in [
        (0, "+00:00"),
        (-1, "-00:00:00.000000001"),
        (9_310_000_000, "+00:00:09.31"),
        (-2_670_000_000_000, "-00:44:30"),
        (NS_PER_DAY - 1, "+23:59:59.999999999"),
    ] {
        assert_eq!(
            Offset::new(UtcOffset::from_nanoseconds(ns).unwrap())
                .unwrap()
                .to_string(),
            expected
        );
    }
    for ns in [i64::MIN, -NS_PER_DAY, NS_PER_DAY, i64::MAX] {
        assert!(UtcOffset::from_nanoseconds(ns).is_none());
    }
    for minutes in -1439..=1439 {
        let zone = Zone::offset(minutes).unwrap();
        let offset =
            Offset::new(UtcOffset::from_minutes(MinuteOffset::new(minutes).unwrap())).unwrap();
        assert_eq!(ZoneId(zone).to_string(), offset.to_string());
    }
}

/// The scratch bound holds at both epoch endpoints with every named zone,
/// expanded years and critical annotations.
#[test]
fn scratch_capacity() {
    let options = Options {
        precision: Precision::Digits(FractionDigits::NANOSECOND),
        time_zone: Display::Critical,
        calendar: Display::Critical,
        ..Options::default()
    };
    let mut longest = 0;
    for token in 0..=u16::MAX {
        let Some(zone) = Zone::from_token(Zone::VERSION, token) else {
            continue;
        };
        for days in [-100_000_000_i128, 100_000_000] {
            let instant = Instant::new(days * i128::from(NS_PER_DAY)).unwrap();
            let zoned = Slots::ZonedDateTime(instant, zone, Calendar::Gregory);
            longest = longest.max(text(zoned, options).len());
        }
    }
    assert_eq!(
        longest + "islamic-umalqura".len() - "gregory".len(),
        MAX_UNITS
    );
}

/// A date outside the class range cannot reach the formatter.
#[test]
fn invalid_date() {
    let bad = Slots::PlainDate(Date::from_epoch_days(i32::MAX), Calendar::Iso);
    assert_eq!(Temporal::new(bad), None);
}
