//! ECMAScript time values on the proleptic Gregorian calendar.
//! UTC is also the local zone. No operation here reads a clock.

#![no_std]
#![forbid(unsafe_code)]

use binary::{from_int64, to_int32, to_int64};
use math::trunc;

const DAY: u32 = 86_400_000;
const LIMIT: i64 = 8_640_000_000_000_000;
const EPOCH_DAYS: i32 = 719_162; // Days from 0001-01-01 to 1970-01-01.

/// A finite time value. The day uses floor division even before the epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Time {
    days: i32,
    millis: u32,
}

impl Time {
    pub fn from_millis(value: i64) -> Option<Self> {
        if !(-LIMIT..=LIMIT).contains(&value) {
            return None;
        }
        let days = i32::try_from(value.div_euclid(i64::from(DAY))).ok()?;
        let millis = u32::try_from(value.rem_euclid(i64::from(DAY))).ok()?;
        Some(Self { days, millis })
    }

    /// Applies `TimeClip`, including converting negative zero to positive zero.
    pub fn clip(value: f64) -> Option<Self> {
        if !value.is_finite() || value.abs() > from_int64(LIMIT) {
            return None;
        }
        Self::from_millis(to_int64(value))
    }

    /// `MakeDay`, `MakeTime`, `MakeDate` and `TimeClip`. Months are zero-based.
    /// Setters and parsing use the full year, including years 0 through 99.
    pub fn make(
        year: f64,
        month: f64,
        day: f64,
        hour: f64,
        minute: f64,
        second: f64,
        millisecond: f64,
    ) -> Option<Self> {
        let (year_delta, month) = split_month(trunc(month))?;
        let year = trunc(year) + year_delta;
        if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&year) {
            return None;
        }
        let year = to_int32(year);
        let before = year.checked_sub(1)?;
        let mut start = before
            .checked_mul(365)?
            .checked_add(before.div_euclid(4))?
            .checked_sub(before.div_euclid(100))?
            .checked_add(before.div_euclid(400))?
            .checked_sub(EPOCH_DAYS)?;
        for length in months(year).into_iter().take(month) {
            start = start.checked_add(length)?;
        }
        // The spec requires binary64 operations in this order. In particular,
        // combining products with fused multiply-add can change the result.
        let days = f64::from(start) + trunc(day) - 1.0;
        let time = trunc(hour) * 3_600_000.0
            + trunc(minute) * 60_000.0
            + trunc(second) * 1000.0
            + trunc(millisecond);
        Self::clip(days * f64::from(DAY) + time)
    }

    pub fn as_millis(self) -> i64 {
        // The private fields bound the result to ±LIMIT and the product to
        // ±100,000,000 days, so neither operation can saturate.
        i64::from(self.days)
            .saturating_mul(i64::from(DAY))
            .saturating_add(i64::from(self.millis))
    }

    pub fn number(self) -> f64 {
        from_int64(self.as_millis())
    }

    pub fn components(self) -> Components {
        self.components_at(0)
    }

    /// Convert a clipped instant to local fields without clipping again.
    /// Local time can lie outside the UTC bounds at either end of the range.
    pub fn components_at(self, offset_minutes: i16) -> Components {
        // Even the full i16 range in minutes plus one day fits in i32.
        let local = i32::from(offset_minutes)
            .saturating_mul(60_000)
            .saturating_add(self.millis.cast_signed());
        let days = self
            .days
            .saturating_add(local.div_euclid(DAY.cast_signed()));
        let millis = local.rem_euclid(DAY.cast_signed()).unsigned_abs();
        // Gregorian eras start in years 1, 401, ... . The last century
        // and the last year of a leap cycle may have one extra day.
        // |days| <= 100,000,023, |era| <= 690 and 0 <= elapsed < 146,097.
        let ordinal = days.saturating_add(EPOCH_DAYS);
        let era = ordinal.div_euclid(146_097);
        let mut elapsed = ordinal.rem_euclid(146_097);
        let mut year = era.saturating_mul(400).saturating_add(1);
        for (span, length, max) in [(100, 36_524, 3), (4, 1461, 24), (1, 365, 3)] {
            let cycles = elapsed.div_euclid(length).min(max);
            elapsed = elapsed.saturating_sub(cycles.saturating_mul(length));
            year = year.saturating_add(cycles.saturating_mul(span));
        }
        let mut month = 0u32;
        for length in months(year) {
            if elapsed < length {
                break;
            }
            elapsed = elapsed.saturating_sub(length);
            month = month.saturating_add(1);
        }
        Components {
            year,
            month,
            day: elapsed.unsigned_abs().saturating_add(1),
            weekday: days.saturating_add(4).rem_euclid(7).unsigned_abs(),
            hour: millis.div_euclid(3_600_000),
            minute: millis.div_euclid(60_000).rem_euclid(60),
            second: millis.div_euclid(1000).rem_euclid(60),
            millisecond: millis.rem_euclid(1000),
        }
    }
}

/// UTC fields. Month and weekday start at zero for January and Sunday.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Components {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub weekday: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millisecond: u32,
}

/// `MakeFullYear` for the constructor, `Date.UTC` and the legacy `setYear`.
pub fn full_year(year: f64) -> f64 {
    if !year.is_finite() {
        return f64::NAN;
    }
    let year = trunc(year);
    if (0.0..=99.0).contains(&year) {
        year + 1900.0
    } else {
        year
    }
}

const fn months(year: i32) -> [i32; 12] {
    let leap = year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0);
    [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ]
}

// MakeDay floors the *mathematical* quotient before rounding to Number.
// Dividing in binary64 first can be off by a year for large month arguments.
fn split_month(month: f64) -> Option<(f64, usize)> {
    if !month.is_finite() {
        return None;
    }
    let (years, month) = if month.abs() < 9_223_372_036_854_775_808.0 {
        let month = to_int64(month);
        (from_int64(month.div_euclid(12)), month)
    } else {
        // At |month| >= 2^63, the quotient is an integer or a multiple
        // of 1/3 of its binary64 spacing (at least 128). Flooring cannot
        // cross a rounding midpoint. Keep the exact integer remainder.
        (month / 12.0, to_int64(month % 12.0))
    };
    Some((years, usize::try_from(month.rem_euclid(12)).ok()?))
}
