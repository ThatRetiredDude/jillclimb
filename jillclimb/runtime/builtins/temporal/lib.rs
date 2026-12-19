//! Value-only Temporal internal slots. Epoch and clock arithmetic is integral.

#![no_std]

use jillclimb_civil_time::NS_PER_MILLISECOND;
use jillclimb_date_style::TimeZone;
use jillclimb_zone_rules::{Possible, Rules};

pub use jillclimb_calendar::{Calendar, MonthCode, Overflow};
pub use jillclimb_civil_time::{
    MinuteOffset, NS_PER_DAY, NS_PER_HOUR, NS_PER_MINUTE, NS_PER_SECOND, OffsetMatch, Time,
    UtcOffset, round_offset,
};
pub use jillclimb_gregorian::Date;

const MIN_DATE: i32 = -100_000_001;
const MAX_DATE: i32 = 100_000_000;

/// Only a value within the bounds for its specific Temporal class can be
/// stored in the heap. Import uses the same checks as creation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Temporal(Slots);

impl Temporal {
    pub fn new(slots: Slots) -> Option<Self> {
        let valid = match slots {
            Slots::Instant(_) | Slots::ZonedDateTime(..) | Slots::PlainTime(_) => true,
            Slots::PlainDate(date, _) | Slots::PlainMonthDay(date, _) => {
                (MIN_DATE..=MAX_DATE).contains(&date.epoch_days())
            }
            Slots::PlainDateTime(dt, _) => {
                let day = dt.date.epoch_days();
                (MIN_DATE..=MAX_DATE).contains(&day)
                    && (day != MIN_DATE || dt.time != Time::MIDNIGHT)
            }
            Slots::PlainYearMonth(date, _) => {
                let fields = date.fields();
                ((-271_821, 4)..=(275_760, 9)).contains(&(fields.year, fields.month))
            }
        };
        valid.then_some(Self(slots))
    }

    pub const fn slots(self) -> Slots {
        self.0
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Slots {
    Instant(Instant),
    PlainDate(Date, Calendar),
    PlainTime(Time),
    PlainDateTime(DateTime, Calendar),
    ZonedDateTime(Instant, Zone, Calendar),
    PlainYearMonth(Date, Calendar),
    PlainMonthDay(Date, Calendar),
}

impl Slots {
    pub const fn calendar(self) -> Option<Calendar> {
        match self {
            Self::Instant(_) | Self::PlainTime(_) => None,
            Self::PlainDate(_, c)
            | Self::PlainDateTime(_, c)
            | Self::PlainYearMonth(_, c)
            | Self::PlainMonthDay(_, c)
            | Self::ZonedDateTime(_, _, c) => Some(c),
        }
    }
}

/// UTC instant, including both ±100,000,000 day endpoints.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Instant(DateTime);

impl Instant {
    pub fn new(nanoseconds: i128) -> Option<Self> {
        let limit = i128::from(jillclimb_date::Time::MAX_MILLIS)
            .saturating_mul(i128::from(NS_PER_MILLISECOND));
        if !(limit.saturating_neg()..=limit).contains(&nanoseconds) {
            return None;
        }
        Some(Self(DateTime::from_nanoseconds(nanoseconds)?))
    }

    pub fn nanoseconds(self) -> i128 {
        self.0.nanoseconds()
    }

    pub const fn utc(self) -> DateTime {
        self.0
    }

    pub fn milliseconds(self) -> i64 {
        // Days use floor division. Both terms and their sum fit in 53 bits.
        i64::from(self.0.date.epoch_days())
            .saturating_mul(86_400_000)
            .saturating_add(self.0.time.nanoseconds().div_euclid(NS_PER_MILLISECOND))
    }
}

impl From<jillclimb_date::Time> for Instant {
    fn from(instant: jillclimb_date::Time) -> Self {
        // The two instant types share their inclusive endpoints. UTC parts
        // already use floor division, and a sub-day value fits in 47 bits.
        let (date, millis) = instant.utc_parts();
        let time = Time::at_nanoseconds(i64::from(millis).saturating_mul(NS_PER_MILLISECOND));
        Self(DateTime { date, time })
    }
}

/// An intermediate ISO date-time. It can represent instants outside the
/// Temporal limits while applying a time zone offset or balancing units.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct DateTime {
    pub date: Date,
    pub time: Time,
}

impl DateTime {
    pub fn from_nanoseconds(ns: i128) -> Option<Self> {
        let day = i32::try_from(ns.div_euclid(i128::from(NS_PER_DAY))).ok()?;
        let nanos = i64::try_from(ns.rem_euclid(i128::from(NS_PER_DAY))).ok()?;
        Some(Self {
            date: Date::from_epoch_days(day),
            time: Time::from_nanoseconds(nanos)?,
        })
    }

    pub fn nanoseconds(self) -> i128 {
        // An ordinal fits in i32 and a day in 47 bits.
        i128::from(self.date.epoch_days())
            .saturating_mul(i128::from(NS_PER_DAY))
            .saturating_add(i128::from(self.time.nanoseconds()))
    }
}

/// Fixed fractional-second precision for Temporal timestamps and durations.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FractionDigits {
    Zero,
    One,
    Two,
    Three,
    Four,
    Five,
    Six,
    Seven,
    Eight,
    Nine,
}

impl FractionDigits {
    pub const SECOND: Self = Self::Zero;
    pub const MILLISECOND: Self = Self::Three;
    pub const MICROSECOND: Self = Self::Six;
    pub const NANOSECOND: Self = Self::Nine;

    /// Floor the original Number without integer wrapping or saturation.
    pub fn from_number(n: f64) -> Option<Self> {
        match n {
            0.0..1.0 => Some(Self::Zero),
            1.0..2.0 => Some(Self::One),
            2.0..3.0 => Some(Self::Two),
            3.0..4.0 => Some(Self::Three),
            4.0..5.0 => Some(Self::Four),
            5.0..6.0 => Some(Self::Five),
            6.0..7.0 => Some(Self::Six),
            7.0..8.0 => Some(Self::Seven),
            8.0..9.0 => Some(Self::Eight),
            9.0..10.0 => Some(Self::Nine),
            _ => None,
        }
    }

    pub const fn get(self) -> u8 {
        match self {
            Self::Zero => 0,
            Self::One => 1,
            Self::Two => 2,
            Self::Three => 3,
            Self::Four => 4,
            Self::Five => 5,
            Self::Six => 6,
            Self::Seven => 7,
            Self::Eight => 8,
            Self::Nine => 9,
        }
    }
}

/// Preserve the requested identifier of a named zone, including a Link.
/// Equality for Temporal methods compares primary identities separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Zone {
    Named(jillclimb_time_zone::Zone),
    Offset(MinuteOffset),
}

impl Zone {
    pub const UTC: Self = Self::Named(jillclimb_time_zone::Zone::UTC);
    pub const VERSION: u32 = jillclimb_time_zone::Zone::VERSION;

    pub fn offset(minutes: i16) -> Option<Self> {
        Some(Self::Offset(MinuteOffset::new(minutes)?))
    }

    pub fn from_token(version: u32, token: u16) -> Option<Self> {
        let name = jillclimb_time_zone::Zone::from_token(version, token)?;
        Some(Self::Named(name))
    }

    pub fn parse(text: &[u16]) -> Option<Self> {
        if let Some(offset) = TimeZone::parse_offset(text) {
            return Some(Self::Offset(offset));
        }
        let name = jillclimb_time_zone::Zone::parse(text)?;
        Some(Self::Named(name))
    }

    pub const fn name(self) -> Option<&'static str> {
        match self {
            Self::Named(zone) => Some(zone.name()),
            Self::Offset(_) => None,
        }
    }

    pub const fn token(self) -> Option<u16> {
        match self {
            Self::Named(zone) => Some(zone.token()),
            Self::Offset(_) => None,
        }
    }

    pub const fn minutes(self) -> Option<i16> {
        match self {
            Self::Named(_) => None,
            Self::Offset(m) => Some(m.offset_minutes()),
        }
    }

    pub fn equivalent(self, other: Self) -> bool {
        if let (Self::Named(a), Self::Named(b)) = (self, other) {
            return a.primary() == b.primary();
        }
        self == other
    }

    pub fn offset_at(self, instant: Instant) -> Option<UtcOffset> {
        match self {
            Self::Named(zone) => {
                let seconds = Rules::new(zone.primary()).offset_seconds(instant.nanoseconds());
                // The zone_rules generator checks every offset is less than a day.
                UtcOffset::from_nanoseconds(i64::from(seconds).checked_mul(NS_PER_SECOND)?)
            }
            Self::Offset(m) => Some(UtcOffset::from_minutes(m)),
        }
    }

    pub fn next_transition(self, instant: Instant) -> Option<Instant> {
        let Self::Named(zone) = self else {
            return None;
        };
        Instant::new(Rules::new(zone.primary()).next_transition(instant.nanoseconds())?)
    }

    pub fn previous_transition(self, instant: Instant) -> Option<Instant> {
        let Self::Named(zone) = self else {
            return None;
        };
        Instant::new(Rules::new(zone.primary()).previous_transition(instant.nanoseconds())?)
    }

    pub fn local(self, instant: Instant) -> Option<DateTime> {
        DateTime::from_nanoseconds(
            instant
                .nanoseconds()
                .checked_add(i128::from(self.offset_at(instant)?.nanoseconds()))?,
        )
    }

    pub fn instant(self, local: DateTime) -> Option<Instant> {
        self.resolve(local, Disambiguation::Compatible, Offset::Wall)
    }

    pub fn start_of_day(self, date: Date) -> Option<Instant> {
        let midnight = DateTime {
            date,
            time: Time::MIDNIGHT,
        };
        match self.possible(midnight)? {
            Possible::Single(ns) | Possible::Gap { transition: ns, .. } => Instant::new(ns),
            Possible::Pair(first, last) => {
                Instant::new(last)?;
                Instant::new(first)
            }
        }
    }

    /// Interpret a local clock reading with an optional explicit offset.
    /// Explicit offsets are considered before gap or fold disambiguation.
    pub fn resolve(
        self,
        local: DateTime,
        disambiguation: Disambiguation,
        offset: Offset,
    ) -> Option<Instant> {
        if let Offset::Use(explicit) = offset {
            let ns = i128::from(explicit.nanoseconds());
            return Instant::new(local.nanoseconds().checked_sub(ns)?);
        }
        // InterpretISODateTimeOffset compares candidate offsets against
        // the unadjusted UTC day. CheckISODaysRange precedes that search.
        if matches!(offset, Offset::Prefer(_) | Offset::Reject(_))
            && !(-MAX_DATE..=MAX_DATE).contains(&local.date.epoch_days())
        {
            return None;
        }
        let (first, last) = match self.possible(local)? {
            Possible::Single(ns) => (Instant::new(ns)?, None),
            Possible::Pair(a, b) => (Instant::new(a)?, Some(Instant::new(b)?)),
            Possible::Gap { before, after, .. } => {
                if matches!(offset, Offset::Reject(_)) {
                    return None;
                }
                // Applying the later offset moves the wall clock backwards.
                let seconds = match disambiguation {
                    Disambiguation::Reject => return None,
                    Disambiguation::Earlier => after,
                    Disambiguation::Compatible | Disambiguation::Later => before,
                };
                let ns = i128::from(seconds).checked_mul(i128::from(NS_PER_SECOND))?;
                return Instant::new(local.nanoseconds().checked_sub(ns)?);
            }
        };
        if let Offset::Prefer(expected) | Offset::Reject(expected) = offset {
            for candidate in [Some(first), last].into_iter().flatten() {
                if expected.matches(self.offset_at(candidate)?) {
                    return Some(candidate);
                }
            }
            if matches!(offset, Offset::Reject(_)) {
                return None;
            }
        }
        if let Some(last) = last {
            match disambiguation {
                Disambiguation::Earlier | Disambiguation::Compatible => Some(first),
                Disambiguation::Later => Some(last),
                Disambiguation::Reject => None,
            }
        } else {
            Some(first)
        }
    }

    fn possible(self, local: DateTime) -> Option<Possible> {
        let ns = local.nanoseconds();
        match self {
            Self::Named(name) => Rules::new(name.primary()).possible(ns),
            Self::Offset(minutes) => {
                let offset = i128::from(UtcOffset::from_minutes(minutes).nanoseconds());
                Some(Possible::Single(ns.checked_sub(offset)?))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Disambiguation {
    #[default]
    Compatible,
    Earlier,
    Later,
    Reject,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Offset {
    Wall,
    Use(UtcOffset),
    Prefer(OffsetMatch),
    Reject(OffsetMatch),
}
