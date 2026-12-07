//! Temporal calendar arithmetic over epoch days and ordinal months.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb_binary::{from_int64, to_int64};
use jillclimb_calendar::{Calendar, Overflow};
use jillclimb_duration::{Duration, Unit};
use jillclimb_gregorian::Date;
use jillclimb_temporal::{Slots, Temporal};

/// Signed date units. Time units are balanced separately by the caller.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DateDuration {
    pub years: i64,
    pub months: i64,
    pub weeks: i64,
    pub days: i64,
}

impl DateDuration {
    /// These four fields of a valid duration are exact safe integers.
    pub const fn from_duration(duration: Duration) -> Self {
        Self {
            years: to_int64(duration.field(Unit::Year)),
            months: to_int64(duration.field(Unit::Month)),
            weeks: to_int64(duration.field(Unit::Week)),
            days: to_int64(duration.field(Unit::Day)),
        }
    }

    /// Calendar units for `Duration::balance`. The caller decides whether
    /// a day lasts 24 hours or ends at a zone-dependent local time.
    pub fn head(self) -> [f64; 3] {
        [self.years, self.months, self.weeks].map(from_int64)
    }

    /// Preserve month code across years, add ordinal months, then regulate
    /// the day once before adding weeks and days.
    pub fn add_to(self, calendar: Calendar, date: Date, overflow: Overflow) -> Option<Date> {
        let mut base = date;
        if self.years != 0 || self.months != 0 {
            let fields = calendar.fields(date);
            let year = i32::try_from(i64::from(fields.year).checked_add(self.years)?).ok()?;
            let ordinal = calendar.ordinal_month(year, fields.month_code, overflow)?;
            let month = Month {
                calendar,
                year,
                ordinal,
            }
            .shift(self.months)?;
            base = month.at(fields.day, overflow)?;
        }
        let days = self.weeks.checked_mul(7)?.checked_add(self.days)?;
        let day = i64::from(base.epoch_days()).checked_add(days)?;
        let result = Date::from_epoch_days(i32::try_from(day).ok()?);
        // ISODateWithinLimits is independent of the calendar.
        Temporal::new(Slots::PlainDate(result, jillclimb_temporal::Calendar::Iso))?;
        Some(result)
    }

    /// Count whole units without iterating over the intervening dates.
    /// `CalendarDateUntil` compares an unregulated day even if absent, e.g.
    /// February 31. Only the residual days start from the regulated date.
    pub fn until(calendar: Calendar, start: Date, end: Date, largest: Unit) -> Option<Self> {
        if largest > Unit::Day {
            return None;
        }
        let days = i64::from(end.epoch_days()).checked_sub(i64::from(start.epoch_days()))?;
        if days == 0 || largest == Unit::Day {
            return Some(Self {
                days,
                ..Self::default()
            });
        }
        if largest == Unit::Week {
            return Some(Self {
                weeks: days.checked_div(7)?,
                days: days.checked_rem(7)?,
                ..Self::default()
            });
        }
        let a = calendar.fields(start);
        let b = calendar.fields(end);
        let sign = days.signum();
        let direction = end.cmp(&start);
        let mut year = a.year;
        if largest == Unit::Year && a.year != b.year {
            // NonISODateSurpasses first compares the original month code,
            // then the ordinal after substituting for a missing leap month.
            let ordinal = calendar.ordinal_month(b.year, a.month_code, Overflow::Constrain)?;
            year = b.year;
            if (a.month_code, a.day).cmp(&(b.month_code, b.day)) == direction
                || (ordinal, a.day).cmp(&(b.month, b.day)) == direction
            {
                year = i32::try_from(i64::from(year).checked_sub(sign)?).ok()?;
            }
        }
        let from = Month {
            calendar,
            year,
            ordinal: calendar.ordinal_month(year, a.month_code, Overflow::Constrain)?,
        };
        let mut target = Month {
            calendar,
            year: b.year,
            ordinal: b.month,
        };
        if a.day.cmp(&b.day) == direction {
            target = target.shift(sign.checked_neg()?)?;
        }
        let base = target.at(a.day, Overflow::Constrain)?;
        Some(Self {
            years: i64::from(year).checked_sub(i64::from(a.year))?,
            months: target.serial()?.checked_sub(from.serial()?)?,
            weeks: 0,
            days: i64::from(end.epoch_days()).checked_sub(i64::from(base.epoch_days()))?,
        })
    }
}

#[derive(Clone, Copy)]
struct Month {
    calendar: Calendar,
    year: i32,
    ordinal: u32,
}

impl Month {
    fn serial(self) -> Option<i64> {
        self.calendar
            .months_before_year(self.year)
            .checked_add(i64::from(self.ordinal))
    }

    fn shift(self, months: i64) -> Option<Self> {
        let serial = self.serial()?.checked_add(months)?;
        // Every year has at least one month. Bisect at most the full i32
        // year range, including for an arbitrary untrusted i64 offset.
        let width = u32::try_from(months.unsigned_abs()).unwrap_or(u32::MAX);
        let (mut low, mut high) = if months < 0 {
            (self.year.saturating_sub_unsigned(width), self.year)
        } else {
            (self.year, self.year.saturating_add_unsigned(width))
        };
        while low <= high {
            let year = low.midpoint(high);
            let ordinal = serial.checked_sub(self.calendar.months_before_year(year))?;
            if ordinal <= 0 {
                high = year.checked_sub(1)?;
            } else if ordinal > i64::from(self.calendar.months_in_year(year)) {
                low = year.checked_add(1)?;
            } else {
                return Some(Self {
                    year,
                    ordinal: u32::try_from(ordinal).ok()?,
                    ..self
                });
            }
        }
        None
    }

    fn at(self, day: u32, overflow: Overflow) -> Option<Date> {
        let last = self.calendar.days_in_month(self.year, self.ordinal)?;
        self.calendar
            .date(self.year, self.ordinal, overflow.limit(day, last)?)
    }
}
