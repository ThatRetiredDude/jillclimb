//! Integral Temporal duration fields and exact time arithmetic.

#![no_std]

use jillclimb_binary::{from_int64, to_int64, to_uint32};
use jillclimb_math::trunc;
use jillclimb_temporal::{NS_PER_DAY, NS_PER_HOUR, NS_PER_MINUTE, NS_PER_SECOND};

// IsValidDuration requires a magnitude strictly less than 2^53 seconds.
const MAX_TIME: i128 = 9_007_199_254_740_992_000_000_000;
const UINT32: f64 = 4_294_967_296.0;

/// An unbalanced duration. The sign of every nonzero field is the same.
#[derive(Clone, Copy, Debug, PartialEq)]
// An aligned i128 would pad every VM frame, including those with no
// suspended Temporal call. The cached total is only accessed by value.
#[repr(Rust, packed(8))]
pub struct Duration {
    fields: [f64; 10],
    day_time: i128,
}

impl Duration {
    pub fn new(mut fields: [f64; 10]) -> Option<Self> {
        let mut negative = None;
        let mut day_time = 0i128;
        for (unit, field) in Unit::ALL.into_iter().zip(&mut fields) {
            if *field == 0.0 {
                *field = 0.0; // Duration fields represent mathematical integers.
                continue;
            }
            if negative.is_some_and(|prev| prev != field.is_sign_negative()) {
                return None;
            }
            negative = Some(field.is_sign_negative());
            let integer = integer(*field)?;
            if let Some(ns) = unit.nanoseconds() {
                day_time = day_time.checked_add(integer.checked_mul(i128::from(ns))?)?;
            } else if field.abs() >= UINT32 {
                return None;
            }
        }
        if day_time <= -MAX_TIME || day_time >= MAX_TIME {
            return None;
        }
        Some(Self { fields, day_time })
    }

    /// Decompose an exact time duration at a caller-selected largest unit.
    /// Only the leading subsecond field can require conversion to an unsafe
    /// integer. Apply `IsValidDuration` *after* rounding it to a Number.
    pub fn balance(date: [f64; 3], total: i128, largest: Unit) -> Option<Self> {
        if total <= -MAX_TIME || total >= MAX_TIME {
            return None;
        }
        let mut remainder = total.checked_abs()?;
        let mut tail = [0.0; 7];
        for (unit, field) in Unit::ALL.into_iter().skip(3).zip(&mut tail) {
            if unit < largest {
                continue;
            }
            let scale = i128::from(unit.nanoseconds()?);
            let magnitude = remainder.checked_div(scale)?;
            remainder = remainder.checked_rem(scale)?;
            let n = number(magnitude)?;
            *field = if total < 0 { -n } else { n };
        }
        Self::join(date, tail)
    }

    pub fn join(head: [f64; 3], tail: [f64; 7]) -> Option<Self> {
        let [years, months, weeks] = head;
        let [days, hours, min, seconds, ms, us, ns] = tail;
        Self::new([years, months, weeks, days, hours, min, seconds, ms, us, ns])
    }

    pub const fn split(self) -> ([f64; 3], [f64; 7]) {
        let [years, months, weeks, tail @ ..] = self.fields;
        ([years, months, weeks], tail)
    }

    pub const fn fields(self) -> [f64; 10] {
        self.fields
    }

    /// The mathematical integer represented by a field. An unbalanced
    /// subsecond field can exceed the safe integer range of a Number.
    pub fn integer(self, unit: Unit) -> Option<i128> {
        integer(self.field(unit))
    }

    pub const fn field(self, unit: Unit) -> f64 {
        let [years, months, weeks, days, hours, min, seconds, ms, us, ns] = self.fields;
        match unit {
            Unit::Year => years,
            Unit::Month => months,
            Unit::Week => weeks,
            Unit::Day => days,
            Unit::Hour => hours,
            Unit::Minute => min,
            Unit::Second => seconds,
            Unit::Millisecond => ms,
            Unit::Microsecond => us,
            Unit::Nanosecond => ns,
        }
    }

    /// Days through nanoseconds using exactly 24 hours per day.
    pub const fn day_time(self) -> i128 {
        self.day_time
    }

    pub fn largest(self) -> Unit {
        for (unit, n) in Unit::ALL.into_iter().zip(self.fields) {
            if n != 0.0 {
                return unit;
            }
        }
        Unit::Nanosecond
    }

    pub fn sign(self) -> i32 {
        for n in self.fields {
            if n < 0.0 {
                return -1;
            }
            if n > 0.0 {
                return 1;
            }
        }
        0
    }

    pub fn negated(self) -> Self {
        Self {
            fields: self.fields.map(|n| if n == 0.0 { 0.0 } else { -n }),
            // The duration bounds are strictly inside i128.
            day_time: self.day_time.saturating_neg(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Unit {
    Year,
    Month,
    Week,
    Day,
    Hour,
    Minute,
    Second,
    Millisecond,
    Microsecond,
    Nanosecond,
}

impl Unit {
    pub const ALL: [Self; 10] = [
        Self::Year,
        Self::Month,
        Self::Week,
        Self::Day,
        Self::Hour,
        Self::Minute,
        Self::Second,
        Self::Millisecond,
        Self::Microsecond,
        Self::Nanosecond,
    ];

    pub const fn nanoseconds(self) -> Option<i64> {
        match self {
            Self::Year | Self::Month | Self::Week => None,
            Self::Day => Some(NS_PER_DAY),
            Self::Hour => Some(NS_PER_HOUR),
            Self::Minute => Some(NS_PER_MINUTE),
            Self::Second => Some(NS_PER_SECOND),
            Self::Millisecond => Some(1_000_000),
            Self::Microsecond => Some(1000),
            Self::Nanosecond => Some(1),
        }
    }

    pub const fn plural(self) -> &'static str {
        match self {
            Self::Year => "years",
            Self::Month => "months",
            Self::Week => "weeks",
            Self::Day => "days",
            Self::Hour => "hours",
            Self::Minute => "minutes",
            Self::Second => "seconds",
            Self::Millisecond => "milliseconds",
            Self::Microsecond => "microseconds",
            Self::Nanosecond => "nanoseconds",
        }
    }

    pub fn parse(text: &[u16]) -> Option<Self> {
        let name = text.strip_suffix(&[115]).unwrap_or(text);
        Self::ALL.into_iter().find(|unit| {
            let singular = unit.plural().trim_end_matches('s');
            name.iter().copied().eq(singular.encode_utf16())
        })
    }
}

/// Convert a finite integral Number, including unsafe integers, exactly.
/// Splitting in base 2^32 makes both limbs safe integers in this domain.
fn integer(n: f64) -> Option<i128> {
    if !n.is_finite()
        || trunc(n).to_bits() != n.to_bits()
        || n.abs() >= 9_007_199_254_740_992_000_000_000.0
    {
        return None;
    }
    let high = to_int64(n.abs() / UINT32);
    let low = to_uint32(n.abs());
    let magnitude = i128::from(high)
        .checked_mul(1 << 32)?
        .checked_add(i128::from(low))?;
    if n < 0.0 {
        magnitude.checked_neg()
    } else {
        Some(magnitude)
    }
}

// Both limbs are exact. Only their sum rounds.
fn number(n: i128) -> Option<f64> {
    let high = i64::try_from(n >> 32).ok()?;
    let low = u32::try_from(n & i128::from(u32::MAX)).ok()?;
    Some(from_int64(high) * UINT32 + f64::from(low))
}
