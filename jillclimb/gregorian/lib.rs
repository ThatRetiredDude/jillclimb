//! Gregorian civil dates and ISO week dates. The year before 1 CE is 0.

#![no_std]
#![forbid(unsafe_code)]

const EPOCH: i32 = 719_162; // Days from 0001-01-01 to 1970-01-01.
const CYCLE: i32 = 146_097; // Days in 400 years.

/// Continuous ordinal day. Calendar months and days are one-based.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Date(i32);

impl Date {
    pub fn new(year: i32, month: u32, day: u32) -> Option<Self> {
        let mut days = year_start(year);
        let index = usize::try_from(month.checked_sub(1)?).ok()?;
        let months = months(year);
        if day == 0 || day > months.get(index)?.unsigned_abs() {
            return None;
        }
        for &length in months.get(..index)? {
            days = days.checked_add(i64::from(length))?;
        }
        days = days.checked_add(i64::from(day.checked_sub(1)?))?;
        Some(Self(i32::try_from(days).ok()?))
    }

    pub const fn from_epoch_days(days: i32) -> Self {
        Self(days)
    }

    pub const fn epoch_days(self) -> i32 {
        self.0
    }

    pub fn fields(self) -> Fields {
        // Gregorian eras start in years ..., -399, 1, 401, ... . Translate
        // the epoch after splitting to keep i32 extrema representable.
        // |era| < 14,710 and elapsed is in [0,146097) so none can saturate.
        let shift = self.0.rem_euclid(CYCLE).saturating_add(EPOCH);
        let era = self
            .0
            .div_euclid(CYCLE)
            .saturating_add(shift.div_euclid(CYCLE));
        let mut elapsed = shift.rem_euclid(CYCLE);
        let mut year = era.saturating_mul(400).saturating_add(1);
        for (span, length, max) in [(100, 36_524, 3), (4, 1461, 24), (1, 365, 3)] {
            let cycles = elapsed.div_euclid(length).min(max);
            elapsed = elapsed.saturating_sub(cycles.saturating_mul(length));
            year = year.saturating_add(cycles.saturating_mul(span));
        }
        let day_of_year = elapsed.unsigned_abs().saturating_add(1);
        let mut month = 1u32;
        for length in months(year) {
            if elapsed < length {
                break;
            }
            elapsed = elapsed.saturating_sub(length);
            month = month.saturating_add(1);
        }
        Fields {
            year,
            month,
            day: elapsed.unsigned_abs().saturating_add(1),
            day_of_year,
            day_of_week: self
                .0
                .rem_euclid(7)
                .saturating_add(3)
                .rem_euclid(7)
                .unsigned_abs()
                .saturating_add(1),
        }
    }

    /// Returns (week year, week number). Each ISO week belongs to
    /// the year containing its Thursday.
    pub fn iso_week(self) -> (i32, u32) {
        let fields = self.fields();
        let mut year = fields.year;
        // Use a signed day number here for the partial weeks at each end.
        let mut thursday = fields
            .day_of_year
            .cast_signed()
            .saturating_sub(fields.day_of_week.cast_signed())
            .saturating_add(4);
        if thursday <= 0 {
            year = year.saturating_sub(1);
            thursday = thursday.saturating_add(days_in_year(year).cast_signed());
        } else if thursday > days_in_year(year).cast_signed() {
            thursday = thursday.saturating_sub(days_in_year(year).cast_signed());
            year = year.saturating_add(1);
        }
        (year, thursday.unsigned_abs().div_ceil(7))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fields {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub day_of_year: u32,
    pub day_of_week: u32,
}

/// Epoch day of January 1, including years only partly representable by Date.
/// Every i32 year is fewer than 8 × 10^11 days from the epoch.
pub fn year_start(year: i32) -> i64 {
    let before = i64::from(year).saturating_sub(1);
    before
        .saturating_mul(365)
        .saturating_add(before.div_euclid(4))
        .saturating_sub(before.div_euclid(100))
        .saturating_add(before.div_euclid(400))
        .saturating_sub(i64::from(EPOCH))
}

pub const fn is_leap_year(year: i32) -> bool {
    year.rem_euclid(4) == 0 && (year.rem_euclid(100) != 0 || year.rem_euclid(400) == 0)
}

pub const fn days_in_year(year: i32) -> u32 {
    if is_leap_year(year) { 366 } else { 365 }
}

pub fn days_in_month(year: i32, month: u32) -> Option<u32> {
    let index = usize::try_from(month.checked_sub(1)?).ok()?;
    Some(months(year).get(index)?.unsigned_abs())
}

const fn months(year: i32) -> [i32; 12] {
    [
        31,
        if is_leap_year(year) { 29 } else { 28 },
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
