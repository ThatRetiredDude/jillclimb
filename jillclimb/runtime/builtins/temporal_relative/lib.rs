//! Temporal arithmetic relative to a calendar or time zone.

#![no_std]

use core::cmp::Ordering;

use jillclimb_calendar_math::DateDuration;
use jillclimb_duration::{Duration, Unit};
use jillclimb_temporal::{
    Calendar, Date, DateTime, Disambiguation, Instant, NS_PER_DAY, Offset, OffsetMatch, Overflow,
    Slots, Temporal, Time, Zone,
};
use jillclimb_temporal_math::{Increment, Rounding, add_instant, add_time};
use jillclimb_temporal_span::Span;

/// Add a duration to a receiver. Subtraction uses its negated duration.
pub fn add(start: Slots, duration: Duration, overflow: Overflow) -> Option<Slots> {
    let result = match start {
        Slots::Instant(t) => Slots::Instant(add_instant(t, duration)?),
        Slots::PlainTime(t) => Slots::PlainTime(add_time(t, duration)?),
        Slots::PlainDate(date, cal) => {
            let mut span = DateDuration::from_duration(duration);
            // Partial days are discarded in both directions.
            span.days =
                i64::try_from(duration.day_time().checked_div(i128::from(NS_PER_DAY))?).ok()?;
            Slots::PlainDate(span.add_to(cal, date, overflow)?, cal)
        }
        Slots::PlainYearMonth(date, cal) => {
            let span = DateDuration::from_duration(duration);
            if span.weeks != 0 || duration.day_time() != 0 {
                return None;
            }
            let start = first_day(cal, date)?;
            let end = span.add_to(cal, start, overflow)?;
            Slots::PlainYearMonth(cal.year_month(end)?, cal)
        }
        Slots::PlainDateTime(dt, cal) => {
            Slots::PlainDateTime(add_plain(dt, cal, duration, overflow)?, cal)
        }
        Slots::ZonedDateTime(t, zone, cal) => {
            Slots::ZonedDateTime(add_zoned(t, zone, cal, duration, overflow)?, zone, cal)
        }
        Slots::PlainMonthDay(..) => return None,
    };
    Some(Temporal::new(result)?.slots())
}

pub fn round(start: Slots, rounding: Rounding) -> Option<Slots> {
    let result = match start {
        Slots::Instant(t) => Slots::Instant(rounding.instant(t)?),
        Slots::PlainTime(t) => Slots::PlainTime(rounding.time(t)?),
        Slots::PlainDateTime(dt, cal) => Slots::PlainDateTime(rounding.date_time(dt)?, cal),
        Slots::ZonedDateTime(t, zone, cal) => {
            Slots::ZonedDateTime(round_zoned(t, zone, rounding)?, zone, cal)
        }
        Slots::PlainDate(..) | Slots::PlainYearMonth(..) | Slots::PlainMonthDay(..) => return None,
    };
    Some(Temporal::new(result)?.slots())
}

/// Duration comparison needs a relative date for unequal calendar durations.
/// A time zone matters only when at least one duration contains a date unit.
pub fn compare(first: Duration, second: Duration, relative: Option<Slots>) -> Option<Ordering> {
    if !matches!(
        relative,
        None | Some(Slots::PlainDate(..) | Slots::ZonedDateTime(..))
    ) {
        return None;
    }
    if first == second {
        return Some(Ordering::Equal);
    }
    let largest = first.largest().min(second.largest());
    if let Some(Slots::ZonedDateTime(t, zone, cal)) = relative
        && largest <= Unit::Day
    {
        let start = add_zoned(t, zone, cal, first, Overflow::Constrain)?;
        let end = add_zoned(t, zone, cal, second, Overflow::Constrain)?;
        return Some(start.cmp(&end));
    }
    if largest >= Unit::Day {
        return Some(first.day_time().cmp(&second.day_time()));
    }
    let Slots::PlainDate(date, cal) = relative? else {
        return None;
    };
    Some(elapsed(first, date, cal)?.cmp(&elapsed(second, date, cal)?))
}

/// Compute until after options have been resolved. Since negates the
/// rounding mode before this call and the returned duration afterwards.
pub fn difference(start: Slots, end: Slots, largest: Unit, rounding: Rounding) -> Option<Duration> {
    if start.calendar() != end.calendar() || !rounding.is_valid_difference(largest) {
        return None;
    }
    let (span, precision) = match (start, end) {
        (Slots::PlainTime(a), Slots::PlainTime(b)) => {
            let elapsed = i128::from(b.nanoseconds().checked_sub(a.nanoseconds())?);
            return rounding.difference(elapsed, largest);
        }
        (Slots::Instant(a), Slots::Instant(b)) => {
            return rounding.difference(b.nanoseconds().checked_sub(a.nanoseconds())?, largest);
        }
        (Slots::PlainDate(a, cal), Slots::PlainDate(b, _)) if rounding.unit <= Unit::Day => {
            (Span::plain(midnight(a), midnight(b), cal), Unit::Day)
        }
        (Slots::PlainYearMonth(a, cal), Slots::PlainYearMonth(b, _))
            if rounding.unit <= Unit::Month =>
        {
            if a == b {
                return Duration::new([0.; 10]);
            }
            let a = first_day(cal, a)?;
            let b = first_day(cal, b)?;
            (Span::plain(midnight(a), midnight(b), cal), Unit::Month)
        }
        (Slots::PlainDateTime(a, cal), Slots::PlainDateTime(b, _)) => {
            (Span::plain(a, b, cal), Unit::Nanosecond)
        }
        (Slots::ZonedDateTime(a, zone, cal), Slots::ZonedDateTime(b, other, _)) => {
            if largest > Unit::Day {
                return rounding.difference(b.nanoseconds().checked_sub(a.nanoseconds())?, largest);
            }
            if !zone.equivalent(other) {
                return None;
            }
            if a == b {
                return Duration::new([0.; 10]);
            }
            (Span::zoned(a, b, zone, cal)?, Unit::Nanosecond)
        }
        _ => return None,
    };
    span.difference(largest, rounding, precision)
}

pub fn round_duration(
    duration: Duration,
    largest: Unit,
    rounding: Rounding,
    relative: Option<Slots>,
) -> Option<Duration> {
    if !rounding.is_valid_difference(largest)
        || (rounding.unit <= Unit::Day
            && rounding.increment != Increment::ONE
            && largest != rounding.unit)
    {
        return None;
    }
    let Some(start) = relative else {
        return rounding.duration(duration, largest);
    };
    relative_span(start, duration)?.difference(largest, rounding, Unit::Nanosecond)
}

pub fn total(duration: Duration, unit: Unit, relative: Option<Slots>) -> Option<f64> {
    match relative {
        Some(start) => relative_span(start, duration)?.total(unit),
        None => jillclimb_temporal_math::total(duration, unit),
    }
}

fn relative_span(start: Slots, duration: Duration) -> Option<Span> {
    match start {
        Slots::PlainDate(date, cal) => {
            let from = midnight(date);
            let to = add_plain(from, cal, duration, Overflow::Constrain)?;
            // Both plain algorithms handle equal endpoints before checking
            // their ranges. Midnight on the first legal date is out of range.
            if from != to {
                Temporal::new(Slots::PlainDateTime(from, cal))?;
                Temporal::new(Slots::PlainDateTime(to, cal))?;
            }
            Some(Span::plain(from, to, cal))
        }
        Slots::ZonedDateTime(t, zone, cal) => {
            let end = add_zoned(t, zone, cal, duration, Overflow::Constrain)?;
            Span::zoned(t, end, zone, cal)
        }
        Slots::Instant(_)
        | Slots::PlainTime(_)
        | Slots::PlainDateTime(..)
        | Slots::PlainYearMonth(..)
        | Slots::PlainMonthDay(..) => None,
    }
}

const fn midnight(date: Date) -> DateTime {
    DateTime {
        date,
        time: Time::MIDNIGHT,
    }
}

fn first_day(cal: Calendar, date: Date) -> Option<Date> {
    let first = cal.year_month(date)?;
    Temporal::new(Slots::PlainDate(first, cal))?;
    Some(first)
}

fn add_plain(
    start: DateTime,
    cal: Calendar,
    duration: Duration,
    overflow: Overflow,
) -> Option<DateTime> {
    let total = i128::from(start.time.nanoseconds()).checked_add(duration.day_time())?;
    let clock = DateTime::from_nanoseconds(total)?;
    let mut span = DateDuration::from_duration(duration);
    span.days = i64::from(clock.date.epoch_days());
    Some(DateTime {
        date: span.add_to(cal, start.date, overflow)?,
        time: clock.time,
    })
}

fn add_zoned(
    start: Instant,
    zone: Zone,
    cal: Calendar,
    duration: Duration,
    overflow: Overflow,
) -> Option<Instant> {
    let span = DateDuration::from_duration(duration);
    if span == DateDuration::default() {
        // Keep the exact instant, including the later occurrence in a fold.
        return add_instant(start, duration);
    }
    let mut dt = zone.local(start)?;
    dt.date = span.add_to(cal, dt.date, overflow)?;
    Temporal::new(Slots::PlainDateTime(dt, cal))?;
    let intermediate = zone.instant(dt)?;
    let days = i128::from(span.days).checked_mul(i128::from(NS_PER_DAY))?;
    let time = duration.day_time().checked_sub(days)?;
    Instant::new(intermediate.nanoseconds().checked_add(time)?)
}

fn round_zoned(start: Instant, zone: Zone, rounding: Rounding) -> Option<Instant> {
    if rounding.unit == Unit::Nanosecond && rounding.increment == Increment::ONE {
        return Some(start);
    }
    let dt = zone.local(start)?;
    if rounding.unit == Unit::Day {
        if rounding.increment != Increment::ONE {
            return None;
        }
        let tomorrow = Date::from_epoch_days(dt.date.epoch_days().checked_add(1)?);
        let lower = zone.start_of_day(dt.date)?.nanoseconds();
        let upper = zone.start_of_day(tomorrow)?.nanoseconds();
        // A transition just after midnight may revisit the previous date.
        let ns = start.nanoseconds().min(upper.checked_sub(1)?);
        let progress = ns.checked_sub(lower)?;
        let step = jillclimb_temporal_math::Step::new(upper.checked_sub(lower)?)?;
        let rounded = jillclimb_temporal_math::round(progress, step, rounding.mode)?;
        return Instant::new(lower.checked_add(rounded)?);
    }
    let rounded = rounding.date_time(dt)?;
    let offset = Offset::Prefer(OffsetMatch::Exact(zone.offset_at(start)?));
    zone.resolve(rounded, Disambiguation::Compatible, offset)
}

fn elapsed(duration: Duration, date: Date, cal: Calendar) -> Option<i128> {
    let mut span = DateDuration::from_duration(duration);
    span.days = 0;
    let end = span.add_to(cal, date, Overflow::Constrain)?;
    let days = end.epoch_days().checked_sub(date.epoch_days())?;
    let ns = i128::from(days).checked_mul(i128::from(NS_PER_DAY))?;
    let total = ns.checked_add(duration.day_time())?;
    // Comparison bounds the time duration, even when the corresponding
    // date with all of its days added would fall outside the date range.
    Duration::balance([0.0; 3], total, Unit::Second)?;
    Some(total)
}
