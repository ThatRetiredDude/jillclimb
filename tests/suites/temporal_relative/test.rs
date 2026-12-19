//! Temporal date and time arithmetic through real calendar and zone rules.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::cmp::Ordering;

use jillclimb_duration::{Duration, Unit};
use jillclimb_temporal::{
    Calendar, Date, DateTime, Disambiguation, Instant, NS_PER_DAY, Offset, Overflow, Slots, Time,
    Zone,
};
use jillclimb_temporal_math::{Increment, Rounding, RoundingMode};
use jillclimb_temporal_relative::{add, compare, difference, round, round_duration, total};

const ISO: Calendar = Calendar::Iso;
const CONSTRAIN: Overflow = Overflow::Constrain;

fn date(y: i32, m: u32, d: u32) -> Date {
    Date::new(y, m, d).unwrap()
}

fn at(date: Date, h: u32, m: u32) -> DateTime {
    DateTime {
        date,
        time: Time::new([h, m, 0, 0, 0, 0]).unwrap(),
    }
}

fn span(months: i32, days: i32, hours: i32) -> Duration {
    Duration::new([
        0.,
        f64::from(months),
        0.,
        f64::from(days),
        f64::from(hours),
        0.,
        0.,
        0.,
        0.,
        0.,
    ])
    .unwrap()
}

fn zoned(zone: Zone, dt: DateTime) -> Slots {
    Slots::ZonedDateTime(zone.instant(dt).unwrap(), zone, ISO)
}

fn rounding(unit: Unit, mode: RoundingMode) -> Rounding {
    Rounding {
        unit,
        mode,
        increment: Increment::ONE,
    }
}

/// Plain dates discard partial days toward zero. Date-times balance
/// across midnight and apply the calendar's month-end overflow policy.
#[test]
fn month_ends() {
    let last = date(2024, 3, 31);
    let d = span(-1, 0, -1);
    let start = Slots::PlainDate(last, ISO);
    assert_eq!(add(start, d, Overflow::Reject), None);
    assert_eq!(
        add(start, d, CONSTRAIN),
        Some(Slots::PlainDate(date(2024, 2, 29), ISO))
    );
    let dt = Slots::PlainDateTime(at(last, 0, 30), ISO);
    assert_eq!(
        add(dt, d, CONSTRAIN),
        Some(Slots::PlainDateTime(at(date(2024, 2, 28), 23, 30), ISO))
    );
    let ym = Slots::PlainYearMonth(last, ISO);
    assert_eq!(add(ym, d, CONSTRAIN), None);
    assert_eq!(
        add(ym, span(-1, 0, 0), Overflow::Reject),
        Some(Slots::PlainYearMonth(date(2024, 2, 1), ISO))
    );
}

/// Date units follow the wall clock. Time units follow the instant,
/// including when the initial wall-clock reading occurs twice.
#[test]
fn zoned_addition() {
    let ny = Zone::parse(&b"America/New_York".map(u16::from)).unwrap();
    let t = zoned(ny, at(date(2024, 3, 9), 12, 0));
    let day = span(0, 1, 0);
    let hours = span(0, 0, 24);
    assert_eq!(
        add(t, day, CONSTRAIN),
        Some(zoned(ny, at(date(2024, 3, 10), 12, 0)))
    );
    assert_eq!(
        add(t, hours, CONSTRAIN),
        Some(zoned(ny, at(date(2024, 3, 10), 13, 0)))
    );
    assert_eq!(compare(day, hours, Some(t)), Some(Ordering::Less));
    assert_eq!(compare(day, hours, None), Some(Ordering::Equal));
    let fold = at(date(2024, 11, 3), 1, 31);
    let later = ny
        .resolve(fold, Disambiguation::Later, Offset::Wall)
        .unwrap();
    let t = Slots::ZonedDateTime(later, ny, ISO);
    assert_eq!(add(t, span(0, 0, 0), CONSTRAIN), Some(t));
    let hour = rounding(Unit::Hour, RoundingMode::Floor);
    let rounded = ny
        .resolve(at(fold.date, 1, 0), Disambiguation::Later, Offset::Wall)
        .unwrap();
    assert_eq!(round(t, hour), Some(Slots::ZonedDateTime(rounded, ny, ISO)));
}

/// A zoned day uses its actual length. A historical clock change that
/// revisits yesterday after midnight must not round past the next boundary.
#[test]
fn zoned_midpoints() {
    let ny = Zone::parse(&b"America/New_York".map(u16::from)).unwrap();
    let day = date(2024, 3, 10);
    let r = rounding(Unit::Day, RoundingMode::HalfExpand);
    assert_eq!(
        round(zoned(ny, at(day, 12, 29)), r),
        Some(zoned(ny, at(day, 0, 0)))
    );
    assert_eq!(
        round(zoned(ny, at(day, 12, 30)), r),
        Some(zoned(ny, at(date(2024, 3, 11), 0, 0)))
    );
    let zone = Zone::parse(&b"America/St_Johns".map(u16::from)).unwrap();
    let day = date(2006, 10, 28);
    let dt = at(day, 23, 30);
    let t = zone
        .resolve(dt, Disambiguation::Later, Offset::Wall)
        .unwrap();
    let next = zone.start_of_day(date(2006, 10, 29)).unwrap();
    assert!(t > next);
    let here = Slots::ZonedDateTime(t, zone, ISO);
    assert_eq!(
        round(here, rounding(Unit::Day, RoundingMode::Ceil)),
        Some(Slots::ZonedDateTime(next, zone, ISO))
    );
    assert_eq!(
        round(here, rounding(Unit::Day, RoundingMode::Floor)),
        Some(zoned(zone, at(day, 0, 0)))
    );
}

/// Comparison can avoid date addition for identical calendar durations
/// and for time-only durations even at an instant range limit.
#[test]
fn comparison_limits() {
    let month = span(1, 0, 0);
    let days = span(0, 29, 0);
    assert_eq!(compare(month, month, None), Some(Ordering::Equal));
    assert_eq!(compare(month, days, None), None);
    let last = Slots::PlainDate(date(2024, 1, 31), ISO);
    assert_eq!(compare(month, days, Some(last)), Some(Ordering::Equal));
    let bound = Instant::new(i128::from(NS_PER_DAY) * 100_000_000).unwrap();
    let t = Slots::ZonedDateTime(bound, Zone::UTC, ISO);
    assert_eq!(
        compare(span(0, 0, 2), span(0, 0, 1), Some(t)),
        Some(Ordering::Greater)
    );
    assert_eq!(compare(span(0, 1, 0), span(0, 0, 24), Some(t)), None);
    let min = Slots::PlainDateTime(
        DateTime::from_nanoseconds(-100_000_001 * i128::from(NS_PER_DAY) + 1).unwrap(),
        ISO,
    );
    assert_eq!(
        round(min, rounding(Unit::Second, RoundingMode::Trunc)),
        None
    );
}

/// A zero smaller calendar field must not discard completed years.
#[test]
fn calendar_window() {
    let start = Slots::PlainDate(date(2023, 1, 1), ISO);
    let end = Slots::PlainDate(date(2024, 1, 3), ISO);
    let r = rounding(Unit::Month, RoundingMode::HalfExpand);
    let year = Duration::join([1., 0., 0.], [0.; 7]).unwrap();
    assert_eq!(difference(start, end, Unit::Year, r), Some(year));
    assert_eq!(difference(end, start, Unit::Year, r), Some(year.negated()));
    // The whole month from Jan 31 to Feb 28 compares an unconstrained day;
    // the *rounding* window uses the constrained day and shifts one month.
    let start = Slots::PlainDateTime(at(date(2023, 1, 31), 0, 0), ISO);
    let end = Slots::PlainDateTime(at(date(2023, 2, 28), 1, 0), ISO);
    let exact = rounding(Unit::Nanosecond, RoundingMode::Trunc);
    assert_eq!(
        difference(start, end, Unit::Month, exact),
        Some(span(0, 28, 1))
    );
    assert_eq!(difference(start, end, Unit::Month, r), Some(span(1, 0, 0)));
    let from = Some(Slots::PlainDate(date(2023, 1, 31), ISO));
    assert_eq!(total(span(1, 0, 1), Unit::Month, from), Some(745. / 744.));
}

/// Carries cross actual month or year boundaries. A week remains a
/// week and has its own rounding parity.
#[test]
fn calendar_carries() {
    let start = Slots::PlainDateTime(at(date(2023, 1, 1), 0, 0), ISO);
    let end = Slots::PlainDateTime(at(date(2023, 12, 31), 23, 50), ISO);
    let r = rounding(Unit::Hour, RoundingMode::Ceil);
    let year = Duration::join([1., 0., 0.], [0.; 7]).unwrap();
    assert_eq!(difference(start, end, Unit::Year, r), Some(year));
    assert_eq!(difference(start, end, Unit::Month, r), Some(span(12, 0, 0)));
    let r = rounding(Unit::Week, RoundingMode::HalfEven);
    let end = Slots::PlainDateTime(at(date(2023, 1, 11), 12, 0), ISO);
    let weeks = Duration::join([0., 0., 2.], [0.; 7]).unwrap();
    assert_eq!(difference(start, end, Unit::Month, r), Some(weeks));
    let from = Some(Slots::PlainDate(date(2024, 1, 1), ISO));
    assert_eq!(total(span(1, 0, 0), Unit::Year, from), Some(31. / 366.));
    assert_eq!(total(span(0, -3, 0), Unit::Month, from), Some(-3. / 31.));
}

/// Both plain and UTC totals use the origin's calendar to count whole
/// months and measure the month that contains the remaining day.
#[test]
fn calendar_month_totals() {
    for (calendar, start, months) in [
        (Calendar::Coptic, date(2020, 9, 11), 26),
        (Calendar::Hebrew, date(2018, 7, 21), 68),
        (Calendar::IslamicTbla, date(2015, 5, 13), 52),
    ] {
        let input = span(months, 1, 0);
        let instant = Zone::UTC.instant(at(start, 0, 0)).unwrap();
        let expected = f64::from(months * 30 + 1) / 30.;
        for origin in [
            Slots::PlainDate(start, calendar),
            Slots::ZonedDateTime(instant, Zone::UTC, calendar),
        ] {
            assert_eq!(total(input, Unit::Month, Some(origin)), Some(expected));
        }
    }
}

/// A long zoned day may leave 24 hours after whole days are removed.
#[test]
fn long_day() {
    let ny = Zone::parse(&b"America/New_York".map(u16::from)).unwrap();
    let a = zoned(ny, at(date(2024, 11, 1), 23, 30));
    let b = zoned(ny, at(date(2024, 11, 3), 23, 0));
    let exact = rounding(Unit::Nanosecond, RoundingMode::Trunc);
    let diff = difference(a, b, Unit::Day, exact).unwrap();
    assert_eq!(diff.fields(), [0., 0., 0., 1., 24., 30., 0., 0., 0., 0.]);
    assert_eq!(add(a, diff, CONSTRAIN), Some(b));
    assert_eq!(total(diff, Unit::Day, Some(a)), Some(1.98));
    assert_eq!(total(diff, Unit::Hour, Some(a)), Some(48.5));
    assert_eq!(
        difference(
            a,
            b,
            Unit::Day,
            rounding(Unit::Hour, RoundingMode::HalfExpand)
        ),
        Some(span(0, 2, 0))
    );
    let local = at(date(2024, 11, 3), 1, 30);
    let later = ny
        .resolve(local, Disambiguation::Later, Offset::Wall)
        .unwrap();
    let from = Some(Slots::ZonedDateTime(later, ny, ISO));
    assert_eq!(total(span(0, 0, 12), Unit::Day, from), Some(0.5));
    assert_eq!(
        round_duration(
            span(0, 0, 12),
            Unit::Day,
            rounding(Unit::Day, RoundingMode::HalfEven),
            from
        ),
        Some(span(0, 0, 0))
    );
}

/// A repeated or missing clock reading can put the target beyond
/// the first day's or week's endpoint. Measure the adjacent interval.
#[test]
fn shifted_zone_boundaries() {
    let ny = Zone::parse(&b"America/New_York".map(u16::from)).unwrap();
    let minutes = |n| Duration::new([0., 0., 0., 0., 0., n, 0., 0., 0., 0.]).unwrap();
    for (origin, delta, expected, lower, upper) in [
        (at(date(2024, 11, 2), 1, 30), 1470., 1.02, 1, 2),
        (at(date(2024, 3, 11), 2, 59), -1439., -1499. / 1440., -2, -1),
    ] {
        let from = zoned(ny, origin);
        let amount = minutes(delta);
        let to = add(from, amount, CONSTRAIN).unwrap();
        assert_eq!(total(amount, Unit::Day, Some(from)), Some(expected));
        for (mode, days) in [(RoundingMode::Floor, lower), (RoundingMode::Ceil, upper)] {
            let r = rounding(Unit::Day, mode);
            let rounded = Some(span(0, days, 0));
            assert_eq!(difference(from, to, Unit::Day, r), rounded);
            assert_eq!(round_duration(amount, Unit::Day, r, Some(from)), rounded);
        }
    }
    let week = zoned(ny, at(date(2024, 10, 27), 1, 30));
    assert_eq!(
        total(minutes(10_110.), Unit::Week, Some(week)),
        Some(339. / 338.)
    );
}

/// A fold across midnight can reverse the local dates. Resolving
/// the starting clock a second time must not reverse elapsed time.
#[test]
fn repeated_midnight() {
    let zone = Zone::parse(&b"America/St_Johns".map(u16::from)).unwrap();
    let midnight = at(date(2006, 10, 29), 0, 0);
    for (pass, minutes) in [(Disambiguation::Earlier, 1.), (Disambiguation::Later, -30.)] {
        let origin = zone.resolve(midnight, pass, Offset::Wall).unwrap();
        let from = Slots::ZonedDateTime(origin, zone, ISO);
        let amount = Duration::new([0., 0., 0., 0., 0., minutes, 0., 0., 0., 0.]).unwrap();
        let to = add(from, amount, CONSTRAIN).unwrap();
        let exact = rounding(Unit::Nanosecond, RoundingMode::Trunc);
        assert_eq!(difference(from, to, Unit::Day, exact), Some(amount));
        assert_eq!(total(amount, Unit::Day, Some(from)), Some(minutes / 1500.));
    }
}

/// A fold across midnight can require two corrections going backwards.
/// The earlier reading on March 5 is already before the target.
#[test]
fn backward_fold() {
    let zone = Zone::parse(&b"Antarctica/Casey".map(u16::from)).unwrap();
    let origin = zoned(zone, at(date(2010, 3, 6), 0, 30));
    let amount = Duration::new([0., 0., 0., 0., -25., -30., 0., 0., 0., 0.]).unwrap();
    let end = add(origin, amount, CONSTRAIN).unwrap();
    let exact = rounding(Unit::Nanosecond, RoundingMode::Trunc);
    assert_eq!(difference(origin, end, Unit::Day, exact), Some(amount));
    assert_eq!(total(amount, Unit::Day, Some(origin)), Some(-17. / 18.));
    for (mode, days) in [
        (RoundingMode::Ceil, 0),
        (RoundingMode::Floor, -2),
        (RoundingMode::HalfEven, 0),
    ] {
        let r = Rounding {
            unit: Unit::Day,
            increment: Increment::new(2).unwrap(),
            mode,
        };
        assert_eq!(
            difference(origin, end, Unit::Day, r),
            Some(span(0, days, 0))
        );
        assert_eq!(
            round_duration(amount, Unit::Day, r, Some(origin)),
            Some(span(0, days, 0))
        );
    }
}

/// Coincident endpoints at a skipped date must preserve the exact
/// inner day, including when the requested precision is finer.
#[test]
fn skipped_date_endpoint() {
    let zone = Zone::parse(&b"Pacific/Apia".map(u16::from)).unwrap();
    let base = zoned(zone, at(date(2012, 1, 1), 12, 0));
    let day = span(0, -1, 0);
    let target = add(base, day, CONSTRAIN).unwrap();
    assert_eq!(add(base, span(0, -2, 0), CONSTRAIN), Some(target));
    assert_eq!(total(day, Unit::Day, Some(base)), Some(-1.));
    for mode in [
        RoundingMode::Floor,
        RoundingMode::Ceil,
        RoundingMode::HalfEven,
    ] {
        for unit in [Unit::Day, Unit::Hour] {
            let r = rounding(unit, mode);
            assert_eq!(round_duration(day, Unit::Day, r, Some(base)), Some(day));
            assert_eq!(difference(base, target, Unit::Day, r), Some(day));
        }
    }
}

/// Rounding past a partial-hour clock change rounds the remainder again.
#[test]
fn half_hour_change() {
    let zone = Zone::parse(&b"Australia/Lord_Howe".map(u16::from)).unwrap();
    let a = zoned(zone, at(date(2024, 10, 6), 0, 0));
    let b = zoned(zone, at(date(2024, 10, 6), 23, 59));
    let r = rounding(Unit::Hour, RoundingMode::Ceil);
    assert_eq!(difference(a, b, Unit::Day, r), Some(span(0, 1, 1)));
    assert_eq!(difference(a, b, Unit::Hour, r), Some(span(0, 0, 24)));
}

/// Mismatched calendars always fail. Mismatched zones permit differences
/// only in time units. Equal endpoints do not bypass option validation.
#[test]
fn difference_options() {
    let instant = Instant::new(123).unwrap();
    let utc = Slots::ZonedDateTime(instant, Zone::UTC, ISO);
    let offset = Slots::ZonedDateTime(instant, Zone::offset(0).unwrap(), ISO);
    let gregory = Slots::ZonedDateTime(instant, Zone::UTC, Calendar::Gregory);
    let r = rounding(Unit::Nanosecond, RoundingMode::Trunc);
    let zero = span(0, 0, 0);
    assert_eq!(difference(utc, offset, Unit::Day, r), None);
    assert_eq!(difference(utc, offset, Unit::Hour, r), Some(zero));
    assert_eq!(difference(utc, gregory, Unit::Hour, r), None);
    // Equal instants need no calendar window once the options are valid.
    let huge = Rounding {
        unit: Unit::Month,
        increment: Increment::new(1_000_000_000).unwrap(),
        ..r
    };
    assert_eq!(difference(utc, utc, Unit::Month, huge), Some(zero));
    for increment in [7, 1000] {
        assert_eq!(
            difference(
                utc,
                utc,
                Unit::Day,
                Rounding {
                    increment: Increment::new(increment).unwrap(),
                    ..r
                }
            ),
            None
        );
    }
    let ym = Slots::PlainYearMonth(date(2024, 3, 17), ISO);
    let other = Slots::PlainYearMonth(date(2025, 4, 30), ISO);
    assert_eq!(difference(ym, ym, Unit::Year, r), None);
    let month = rounding(Unit::Month, RoundingMode::Trunc);
    assert_eq!(
        difference(ym, other, Unit::Month, month),
        Some(span(13, 0, 0))
    );
    assert_eq!(
        round_duration(
            zero,
            Unit::Year,
            Rounding {
                increment: Increment::new(2).unwrap(),
                ..month
            },
            Some(utc)
        ),
        None
    );
    assert_eq!(total(zero, Unit::Year, None), None);
}

/// The minimum date exists but its midnight is outside the date-time range.
/// Equal plain endpoints return zero before imposing date-time limits.
#[test]
fn relative_limits() {
    let min = Slots::PlainDate(Date::from_epoch_days(-100_000_001), ISO);
    let zero = span(0, 0, 0);
    let hour = span(0, 0, 1);
    assert_eq!(total(zero, Unit::Year, Some(min)), Some(0.));
    assert_eq!(total(hour, Unit::Hour, Some(min)), None);
    let r = rounding(Unit::Day, RoundingMode::Trunc);
    let next = Slots::PlainDate(Date::from_epoch_days(-100_000_000), ISO);
    assert_eq!(difference(min, next, Unit::Day, r), Some(span(0, 1, 0)));
    let end = Slots::PlainDate(Date::from_epoch_days(100_000_000), ISO);
    assert_eq!(total(span(0, 1, 0), Unit::Hour, Some(end)), None);
    assert_eq!(total(hour, Unit::Hour, Some(end)), Some(1.));
    let huge = Rounding {
        unit: Unit::Year,
        increment: Increment::new(1_000_000_000).unwrap(),
        ..r
    };
    assert_eq!(difference(next, end, Unit::Year, huge), None);
}
