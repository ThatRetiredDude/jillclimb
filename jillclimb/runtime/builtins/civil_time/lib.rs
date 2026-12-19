//! ISO clock times and UTC offsets independent of calendar and time zone data.

#![no_std]
#![forbid(unsafe_code)]

pub const NS_PER_SECOND: i64 = 1_000_000_000;
pub const NS_PER_MINUTE: i64 = 60 * NS_PER_SECOND;
pub const NS_PER_HOUR: i64 = 60 * NS_PER_MINUTE;
pub const NS_PER_DAY: i64 = 24 * NS_PER_HOUR;
pub const NS_PER_MILLISECOND: i64 = 1_000_000;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Time(i64);

impl Time {
    pub const MIDNIGHT: Self = Self(0);
    pub const RADICES: [u32; 6] = [24, 60, 60, 1000, 1000, 1000];

    /// Hour through nanosecond, without balancing any overflowing field.
    pub fn new(fields: [u32; 6]) -> Option<Self> {
        let mut ns = 0i64;
        for (field, radix) in fields.into_iter().zip(Self::RADICES) {
            if field >= radix {
                return None;
            }
            ns = ns
                .checked_mul(i64::from(radix))?
                .checked_add(i64::from(field))?;
        }
        Some(Self(ns))
    }

    pub fn from_nanoseconds(nanos: i64) -> Option<Self> {
        (0..NS_PER_DAY).contains(&nanos).then_some(Self(nanos))
    }

    /// UTC clock time at an epoch displacement, including before midnight.
    pub const fn at_nanoseconds(ns: i64) -> Self {
        Self(ns.rem_euclid(NS_PER_DAY))
    }

    pub fn fields(self) -> [u32; 6] {
        let mut fields = [0; 6];
        let mut ns = self.0;
        for (field, radix) in fields.iter_mut().rev().zip(Self::RADICES.into_iter().rev()) {
            // Remainder is non-negative and strictly below 1000.
            *field = u32::try_from(ns.rem_euclid(i64::from(radix))).unwrap_or_default();
            ns = ns.div_euclid(i64::from(radix));
        }
        fields
    }

    pub const fn nanoseconds(self) -> i64 {
        self.0
    }
}

/// A minute offset with magnitude less than one day.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MinuteOffset(i16);

impl MinuteOffset {
    pub const fn new(minutes: i16) -> Option<Self> {
        const MINUTES_PER_DAY: u16 = 24 * 60;
        if minutes.unsigned_abs() < MINUTES_PER_DAY {
            Some(Self(minutes))
        } else {
            None
        }
    }

    pub const fn offset_minutes(self) -> i16 {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OffsetMatch {
    Exact(UtcOffset),
    Minutes(MinuteOffset),
}

impl OffsetMatch {
    pub fn offset(self) -> UtcOffset {
        match self {
            Self::Exact(offset) => offset,
            Self::Minutes(minutes) => UtcOffset::from_minutes(minutes),
        }
    }

    pub fn matches(self, actual: UtcOffset) -> bool {
        match self {
            Self::Exact(expected) => actual == expected,
            Self::Minutes(expected) => {
                round_offset(actual) == UtcOffset::from_minutes(expected).nanoseconds()
            }
        }
    }
}

/// Signed UTC offset with magnitude strictly below one day.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UtcOffset(i64);

impl UtcOffset {
    pub const ZERO: Self = Self(0);

    pub fn from_minutes(minutes: MinuteOffset) -> Self {
        Self(i64::from(minutes.offset_minutes()).saturating_mul(NS_PER_MINUTE))
    }

    pub fn from_nanoseconds(ns: i64) -> Option<Self> {
        (ns.unsigned_abs() < NS_PER_DAY.unsigned_abs()).then_some(Self(ns))
    }

    pub const fn nanoseconds(self) -> i64 {
        self.0
    }

    pub const fn magnitude(self) -> Time {
        Time(self.0.saturating_abs())
    }
}

/// RFC 9557 minute precision uses half-expand rounding, including historical
/// offsets west of UTC. All IANA offsets have magnitude below one day.
/// The result can have magnitude one day, so is not itself a UTC offset.
pub const fn round_offset(offset: UtcOffset) -> i64 {
    let ns = offset.nanoseconds();
    let minutes = ns
        .saturating_abs()
        .saturating_add(NS_PER_MINUTE.div_euclid(2))
        .div_euclid(NS_PER_MINUTE);
    minutes
        .saturating_mul(NS_PER_MINUTE)
        .saturating_mul(ns.signum())
}
