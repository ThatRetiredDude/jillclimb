//! Temporal rounding and arithmetic independent of calendar and time zone.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_duration::{Duration, Unit};
use jillclimb_temporal::{DateTime, Instant, NS_PER_DAY, Time};

pub use jillclimb_rounding::RoundingMode;

// GetRoundingIncrementOption, independent of the method's unit restrictions.
pub const MAX_INCREMENT: u32 = 1_000_000_000;

/// Resolved options. Each operation checks its own unit and increment rules.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rounding {
    pub unit: Unit,
    pub mode: RoundingMode,
    pub increment: u32,
}

impl Rounding {
    /// Convert fractional second digits to a rounding increment for `toString`.
    pub fn fraction(digits: Option<u8>, mode: RoundingMode) -> Option<Self> {
        let digits = digits.unwrap_or(9);
        let (unit, places): (Unit, u8) = match digits {
            0 => (Unit::Second, 0),
            1..=3 => (Unit::Millisecond, 3),
            4..=6 => (Unit::Microsecond, 6),
            7..=9 => (Unit::Nanosecond, 9),
            _ => return None,
        };
        Some(Self {
            unit,
            mode,
            increment: 10u32.checked_pow(u32::from(places.checked_sub(digits)?))?,
        })
    }

    /// The common part of `GetDifferenceSettings`. The receiver determines
    /// which units are allowed and whether the rounding mode is negated.
    pub fn is_valid_difference(self, largest: Unit) -> bool {
        if largest > self.unit || !(1..=MAX_INCREMENT).contains(&self.increment) {
            return false;
        }
        if let Some(maximum) = self.radix() {
            return self.increment < maximum && maximum.checked_rem(self.increment) == Some(0);
        }
        true
    }

    pub fn time(self, time: Time) -> Option<Time> {
        if self.unit < Unit::Hour {
            return None;
        }
        wrap(self.clock(time)?)
    }

    /// Return an intermediate ISO date-time. Callers enforce the receiving
    /// class's range after interpreting any time zone.
    pub fn date_time(self, date_time: DateTime) -> Option<DateTime> {
        let days = i128::from(date_time.date.epoch_days()).checked_mul(i128::from(NS_PER_DAY))?;
        DateTime::from_nanoseconds(days.checked_add(self.clock(date_time.time)?)?)
    }

    pub fn instant(self, instant: Instant) -> Option<Instant> {
        if self.unit < Unit::Hour || !(1..=MAX_INCREMENT).contains(&self.increment) {
            return None;
        }
        let step = self.step()?;
        if i128::from(NS_PER_DAY).checked_rem(step)? != 0 {
            return None;
        }
        // RoundNumberToIncrementAsIfPositive makes truncation point toward
        // the beginning of time, even for a negative epoch offset.
        let mode = match self.mode {
            RoundingMode::Expand | RoundingMode::Ceil => RoundingMode::Ceil,
            RoundingMode::Trunc | RoundingMode::Floor => RoundingMode::Floor,
            RoundingMode::HalfExpand | RoundingMode::HalfCeil => RoundingMode::HalfCeil,
            RoundingMode::HalfTrunc | RoundingMode::HalfFloor => RoundingMode::HalfFloor,
            RoundingMode::HalfEven => RoundingMode::HalfEven,
        };
        Instant::new(round(instant.nanoseconds(), step, mode)?)
    }

    /// `Duration.toString` keeps unbalanced fields at full precision, and
    /// balances through at least seconds at reduced precision.
    pub fn duration_format(self, duration: Duration) -> Option<Duration> {
        if !self.is_valid_difference(Unit::Second) {
            return None;
        }
        if self.unit == Unit::Nanosecond && self.increment == 1 {
            return Some(duration);
        }
        // Every allowed step divides a day an even number of times. Including
        // the input days in the rounding therefore preserves half-even ties.
        Duration::balance(
            duration.split().0,
            round(duration.day_time(), self.step()?, self.mode)?,
            duration.largest().min(Unit::Second),
        )
    }

    pub fn duration(self, duration: Duration, largest: Unit) -> Option<Duration> {
        if duration.largest() < Unit::Day || largest < Unit::Day {
            return None;
        }
        self.balance(duration.day_time(), largest)
    }

    /// Fixed-unit difference. Pass the other time minus the receiver's time.
    /// For since, negate the mode beforehand and the duration afterwards.
    pub fn difference(self, ns: i128, largest: Unit) -> Option<Duration> {
        if largest < Unit::Hour {
            return None;
        }
        self.balance(ns, largest)
    }

    fn balance(self, ns: i128, largest: Unit) -> Option<Duration> {
        if !self.is_valid_difference(largest) {
            return None;
        }
        Duration::balance([0.0; 3], round(ns, self.step()?, self.mode)?, largest)
    }

    fn clock(self, time: Time) -> Option<i128> {
        if !self.is_valid_difference(Unit::Day) || (self.unit == Unit::Day && self.increment != 1) {
            return None;
        }
        // RoundTime resets half-even parity at the next larger clock field.
        // E.g. 01:10 rounded to 20 minutes ties at 0, not 3, increments.
        let period = i128::from(self.unit.nanoseconds()?)
            .checked_mul(i128::from(self.radix().unwrap_or(1)))?;
        let value = i128::from(time.nanoseconds());
        let quantity = value.checked_rem(period)?;
        value
            .checked_sub(quantity)?
            .checked_add(round(quantity, self.step()?, self.mode)?)
    }

    /// Fixed size in nanoseconds after operation-specific option validation.
    pub fn step(self) -> Option<i128> {
        i128::from(self.unit.nanoseconds()?).checked_mul(i128::from(self.increment))
    }

    const fn radix(self) -> Option<u32> {
        match self.unit {
            Unit::Year | Unit::Month | Unit::Week | Unit::Day => None,
            Unit::Hour => Some(24),
            Unit::Minute | Unit::Second => Some(60),
            Unit::Millisecond | Unit::Microsecond | Unit::Nanosecond => Some(1000),
        }
    }
}

/// Round a signed integer to a positive increment without a floating-point
/// intermediate. Zero, negative increments and unrepresentable results fail.
pub fn round(ns: i128, increment_ns: i128, mode: RoundingMode) -> Option<i128> {
    if increment_ns <= 0 {
        return None;
    }
    let remainder = ns.checked_rem(increment_ns)?;
    if remainder == 0 {
        return Some(ns);
    }
    let distance = remainder.checked_abs()?;
    let halfway = distance.cmp(&increment_ns.checked_sub(distance)?);
    let mut count = ns.checked_div(increment_ns)?;
    if mode.increase(ns < 0, halfway, count & 1 != 0) {
        count = count.checked_add(ns.signum())?;
    }
    count.checked_mul(increment_ns)
}

/// `PlainTime` ignores all date fields. Whole days vanish in the remainder.
pub fn add_time(time: Time, duration: Duration) -> Option<Time> {
    wrap(i128::from(time.nanoseconds()).checked_add(duration.day_time())?)
}

pub fn add_instant(instant: Instant, duration: Duration) -> Option<Instant> {
    if duration.largest() < Unit::Hour {
        return None;
    }
    Instant::new(instant.nanoseconds().checked_add(duration.day_time())?)
}

pub fn add_duration(first: Duration, second: Duration) -> Option<Duration> {
    let largest = first.largest().min(second.largest());
    if largest < Unit::Day {
        return None;
    }
    Duration::balance(
        [0.0; 3],
        first.day_time().checked_add(second.day_time())?,
        largest,
    )
}

pub fn total(duration: Duration, unit: Unit) -> Option<f64> {
    if duration.largest() < Unit::Day {
        return None;
    }
    fraction(duration.day_time(), unit.nanoseconds()?)
}

/// Convert a signed rational to the nearest Number, ties to even. Converting
/// the numerator to a Number before division would round twice.
pub fn fraction(numerator: i128, denominator: i64) -> Option<f64> {
    if denominator <= 0 {
        return None;
    }
    if numerator == 0 {
        return Some(0.0);
    }
    let mut n = numerator.unsigned_abs();
    let mut d = u128::try_from(denominator).ok()?;
    // Align to obtain 53 or 54 significant bits. Shifting n left gives
    // it at most 63 + 53 bits. Shifting d left gives it at most 128 - 53.
    let n_log = n.checked_ilog2()?;
    let d_log = d.checked_ilog2()?;
    let target = d_log.checked_add(53)?;
    n = n.checked_shl(target.saturating_sub(n_log))?;
    d = d.checked_shl(n_log.saturating_sub(target))?;
    let mut exponent = 1022u32.checked_add(n_log)?.checked_sub(d_log)?;
    if n.checked_div(d)? >= 1 << 53 {
        exponent = exponent.checked_add(1)?;
        d = d.checked_mul(2)?;
    }
    let mut mantissa = u64::try_from(n.checked_div(d)?).ok()?;
    let remainder = n.checked_rem(d)?;
    let halfway = remainder.cmp(&d.checked_sub(remainder)?);
    if RoundingMode::HalfEven.increase(false, halfway, mantissa & 1 != 0) {
        mantissa = mantissa.checked_add(1)?;
    }
    // The ratio is normal (2^-63 < magnitude <= 2^127). Addition
    // propagates a carry into the exponent if rounding reached 2^53.
    let digits = mantissa.checked_sub(1 << 52)?;
    let bits = (u64::from(exponent) << 52).checked_add(digits)?;
    let sign = u64::from(numerator < 0) << 63;
    Some(f64::from_bits(sign | bits))
}

fn wrap(ns: i128) -> Option<Time> {
    let time = ns.checked_rem_euclid(i128::from(NS_PER_DAY))?;
    Time::from_nanoseconds(i64::try_from(time).ok()?)
}
