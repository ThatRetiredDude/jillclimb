//! ECMAScript time values on the proleptic Gregorian calendar.
//! UTC is also the local zone. No operation here reads a clock.

#![no_std]

use jillclimb_binary::{from_int64, to_int32, to_int64};
use jillclimb_gregorian::Date;
use jillclimb_math::trunc;

const DAY: u32 = 86_400_000;

/// The `[[DateValue]]` slot holds a clipped instant or NaN. The latter
/// retains its payload for bit-exact snapshot round trips.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DateValue(Slot);

impl DateValue {
    pub const fn new(time: Option<Time>) -> Self {
        match time {
            Some(time) => Self(Slot::Valid(time)),
            None => Self(Slot::Invalid(f64::NAN)),
        }
    }

    /// Decode an already-clipped snapshot value. Fractions and negative
    /// zero are malformed here even though `TimeClip` accepts them as input.
    pub fn from_bits(bits: u64) -> Option<Self> {
        let number = f64::from_bits(bits);
        if number.is_nan() {
            return Some(Self(Slot::Invalid(number)));
        }
        let time = Time::clip(number)?;
        (time.number().to_bits() == bits).then_some(Self(Slot::Valid(time)))
    }

    pub const fn time(self) -> Option<Time> {
        match self.0 {
            Slot::Valid(time) => Some(time),
            Slot::Invalid(_) => None,
        }
    }

    pub fn to_bits(self) -> u64 {
        match self.0 {
            Slot::Valid(time) => time.number().to_bits(),
            Slot::Invalid(nan) => nan.to_bits(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Slot {
    Valid(Time),
    Invalid(f64),
}

/// A finite time value. The day uses floor division even before the epoch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Time(WallTime);

impl Time {
    /// Inclusive magnitude limit for ECMAScript instants.
    pub const MAX_MILLIS: i64 = 8_640_000_000_000_000;

    pub fn from_millis(value: i64) -> Option<Self> {
        if !(-Self::MAX_MILLIS..=Self::MAX_MILLIS).contains(&value) {
            return None;
        }
        Some(Self(WallTime::from_millis(value)?))
    }

    /// Applies `TimeClip`, including converting negative zero to positive zero.
    pub fn clip(value: f64) -> Option<Self> {
        if !value.is_finite() || value.abs() > from_int64(Self::MAX_MILLIS) {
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
        let start = Date::new(year, month.checked_add(1)?, 1)?.epoch_days();
        // The spec requires binary64 operations in this order. In particular,
        // combining products with fused multiply-add can change the result.
        let days = f64::from(start) + trunc(day) - 1.0;
        let time = trunc(hour) * 3_600_000.0
            + trunc(minute) * 60_000.0
            + trunc(second) * 1000.0
            + trunc(millisecond);
        Self::clip(days * f64::from(DAY) + time)
    }

    /// UTC date and nonnegative milliseconds since its midnight.
    pub const fn utc_parts(self) -> (Date, u32) {
        (self.0.date, self.0.millis)
    }

    pub fn as_millis(self) -> i64 {
        // The private fields bound the result to ±MAX_MILLIS and the product to
        // ±100,000,000 days, so neither operation can saturate.
        i64::from(self.0.date.epoch_days())
            .saturating_mul(i64::from(DAY))
            .saturating_add(i64::from(self.0.millis))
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
        self.components_at_seconds(i32::from(offset_minutes).saturating_mul(60))
    }

    /// Resolve local fields for offsets including historical seconds.
    pub fn components_at_seconds(self, offset: i32) -> Components {
        self.local_at_seconds(offset).components()
    }

    /// Split whole days first so the sum of two sub-day values fits i32.
    pub const fn local_at_seconds(self, offset: i32) -> WallTime {
        let local = offset
            .rem_euclid(86_400)
            .saturating_mul(1000)
            .saturating_add(self.0.millis.cast_signed());
        let days = self
            .0
            .date
            .epoch_days()
            .saturating_add(offset.div_euclid(86_400))
            .saturating_add(local.div_euclid(DAY.cast_signed()));
        WallTime {
            date: Date::from_epoch_days(days),
            millis: local.rem_euclid(DAY.cast_signed()).unsigned_abs(),
        }
    }
}

/// Only instants are shifted into the formatter's time zone. Plain
/// Temporal values have class-specific bounds that extend beyond `TimeClip`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Moment {
    Instant(Time),
    Plain(WallTime),
}

impl Moment {
    /// Project a wall-clock value after validating its Temporal class.
    /// The day must be representable even when the instant would clip.
    pub fn plain(millis: i64) -> Option<Self> {
        Some(Self::Plain(WallTime::from_millis(millis)?))
    }
}

impl From<Time> for Moment {
    fn from(time: Time) -> Self {
        Self::Instant(time)
    }
}

/// Local calendar day and milliseconds since the start of that day.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WallTime {
    date: Date,
    millis: u32,
}

impl WallTime {
    fn from_millis(value: i64) -> Option<Self> {
        let days = i32::try_from(value.div_euclid(i64::from(DAY))).ok()?;
        let millis = u32::try_from(value.rem_euclid(i64::from(DAY))).ok()?;
        Some(Self {
            date: Date::from_epoch_days(days),
            millis,
        })
    }

    pub const fn date(self) -> Date {
        self.date
    }

    pub fn components(self) -> Components {
        let fields = self.date.fields();
        let millis = self.millis;
        Components {
            year: fields.year,
            month: fields.month.saturating_sub(1),
            day: fields.day,
            weekday: fields.day_of_week.rem_euclid(7),
            hour: millis.div_euclid(3_600_000),
            minute: millis.div_euclid(60_000).rem_euclid(60),
            second: millis.div_euclid(1000).rem_euclid(60),
            millisecond: millis.rem_euclid(1000),
        }
    }
}

/// Civil fields. Month and weekday start at zero for January and Sunday.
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

// MakeDay floors the *mathematical* quotient before rounding to Number.
// Dividing in binary64 first can be off by a year for large month arguments.
fn split_month(month: f64) -> Option<(f64, u32)> {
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
    Some((years, u32::try_from(month.rem_euclid(12)).ok()?))
}
