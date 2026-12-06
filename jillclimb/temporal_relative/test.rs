//! Temporal date and time arithmetic through real calendar and zone rules.

#![cfg(test)]
#![forbid(unsafe_code)]

use std::cmp::Ordering;

use duration::{Duration, Unit};
use temporal::{
    Calendar, Date, DateTime, Disambiguation, Instant, NS_PER_DAY, Offset, Overflow, Slots, Time,
    Zone,
};
use temporal_math::{Rounding, RoundingMode};
use temporal_relative::{add, compare, round};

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
        increment: 1,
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
