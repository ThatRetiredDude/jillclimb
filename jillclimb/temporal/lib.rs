//! Value-only Temporal internal slots. Epoch and clock arithmetic is integral.

#![no_std]
#![forbid(unsafe_code)]

use date_style::TimeZone;
use zone_rules::{Possible, Rules};

pub use gregorian::Date;

pub const NS_PER_SECOND: i64 = 1_000_000_000;
pub const NS_PER_MINUTE: i64 = 60 * NS_PER_SECOND;
pub const NS_PER_HOUR: i64 = 60 * NS_PER_MINUTE;
pub const NS_PER_DAY: i64 = 24 * NS_PER_HOUR;
const MAX_EPOCH_NS: i128 = 8_640_000_000_000_000_000_000;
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
        if !(-MAX_EPOCH_NS..=MAX_EPOCH_NS).contains(&nanoseconds) {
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
            .saturating_add(self.0.time.nanoseconds().div_euclid(1_000_000))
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
            time: Time(nanos),
        })
    }

    pub fn nanoseconds(self) -> i128 {
        // An ordinal fits in i32 and a day in 47 bits.
        i128::from(self.date.epoch_days())
            .saturating_mul(i128::from(NS_PER_DAY))
            .saturating_add(i128::from(self.time.nanoseconds()))
    }
}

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

    pub fn fields(self) -> [u32; 6] {
        let mut fields = [0; 6];
        let mut ns = self.0;
        for (field, radix) in fields.iter_mut().zip(Self::RADICES).rev() {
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Calendar {
    Iso,
    Gregory,
}

impl Calendar {
    pub fn parse(text: &[u16]) -> Option<Self> {
        [Self::Iso, Self::Gregory]
            .into_iter()
            .find(|c| ascii_equal(text, c.name()))
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::Iso => "iso8601",
            Self::Gregory => "gregory",
        }
    }
}

/// Preserve the requested identifier of a named zone, including a Link.
/// Equality for Temporal methods compares primary identities separately.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Zone(ZoneKind);

impl Zone {
    pub const UTC: Self = Self(ZoneKind::Named(time_zone::Zone::UTC));
    pub const VERSION: u32 = time_zone::Zone::VERSION;

    pub fn offset(minutes: i16) -> Option<Self> {
        (-1439..=1439)
            .contains(&minutes)
            .then_some(Self(ZoneKind::Offset(minutes)))
    }

    pub fn from_token(version: u32, token: u16) -> Option<Self> {
        let name = time_zone::Zone::from_token(version, token)?;
        Some(Self(ZoneKind::Named(name)))
    }

    pub fn parse(text: &[u16]) -> Option<Self> {
        if let Some(offset) = TimeZone::parse_offset(text) {
            return Self::offset(offset.offset_minutes());
        }
        let name = time_zone::Zone::parse(text)?;
        Some(Self(ZoneKind::Named(name)))
    }

    pub const fn name(self) -> Option<&'static str> {
        match self.0 {
            ZoneKind::Named(zone) => Some(zone.name()),
            ZoneKind::Offset(_) => None,
        }
    }

    pub const fn token(self) -> Option<u16> {
        match self.0 {
            ZoneKind::Named(zone) => Some(zone.token()),
            ZoneKind::Offset(_) => None,
        }
    }

    pub const fn minutes(self) -> Option<i16> {
        match self.0 {
            ZoneKind::Named(_) => None,
            ZoneKind::Offset(m) => Some(m),
        }
    }

    pub fn equivalent(self, other: Self) -> bool {
        if let (ZoneKind::Named(a), ZoneKind::Named(b)) = (self.0, other.0) {
            return a.primary() == b.primary();
        }
        self == other
    }

    pub fn offset_at(self, instant: Instant) -> i64 {
        match self.0 {
            ZoneKind::Named(zone) => {
                let seconds = Rules::new(zone).offset_seconds(instant.nanoseconds());
                i64::from(seconds).saturating_mul(NS_PER_SECOND)
            }
            ZoneKind::Offset(m) => i64::from(m).saturating_mul(NS_PER_MINUTE),
        }
    }

    pub fn next_transition(self, instant: Instant) -> Option<Instant> {
        let ZoneKind::Named(zone) = self.0 else {
            return None;
        };
        Instant::new(Rules::new(zone).next_transition(instant.nanoseconds())?)
    }

    pub fn previous_transition(self, instant: Instant) -> Option<Instant> {
        let ZoneKind::Named(zone) = self.0 else {
            return None;
        };
        Instant::new(Rules::new(zone).previous_transition(instant.nanoseconds())?)
    }

    pub fn local(self, instant: Instant) -> Option<DateTime> {
        DateTime::from_nanoseconds(
            instant
                .nanoseconds()
                .checked_add(i128::from(self.offset_at(instant)))?,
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
        if let Offset::Use(ns) = offset {
            if ns.unsigned_abs() >= NS_PER_DAY.unsigned_abs() {
                return None;
            }
            return Instant::new(local.nanoseconds().checked_sub(i128::from(ns))?);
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
                if expected.matches(self.offset_at(candidate)) {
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
        match self.0 {
            ZoneKind::Named(name) => Rules::new(name).possible(ns),
            ZoneKind::Offset(minutes) => {
                let offset = i128::from(minutes).checked_mul(i128::from(NS_PER_MINUTE))?;
                Some(Possible::Single(ns.checked_sub(offset)?))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ZoneKind {
    Named(time_zone::Zone),
    Offset(i16),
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
    Use(i64),
    Prefer(OffsetMatch),
    Reject(OffsetMatch),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OffsetMatch {
    Exact(i64),
    Minutes(i64),
}

impl OffsetMatch {
    const fn matches(self, ns: i64) -> bool {
        match self {
            Self::Exact(expected) => ns == expected,
            Self::Minutes(expected) => ns == expected || round_offset(ns) == expected,
        }
    }
}

/// RFC 9557 minute precision uses half-expand rounding, including historical
/// offsets west of UTC. All IANA offsets have magnitude below one day.
pub const fn round_offset(ns: i64) -> i64 {
    let minutes = ns
        .saturating_abs()
        .saturating_add(30_000_000_000)
        .div_euclid(NS_PER_MINUTE);
    minutes
        .saturating_mul(NS_PER_MINUTE)
        .saturating_mul(ns.signum())
}

fn ascii_equal(text: &[u16], name: &str) -> bool {
    text.len() == name.len()
        && text
            .iter()
            .zip(name.bytes())
            .all(|(&unit, byte)| u8::try_from(unit).is_ok_and(|c| c.eq_ignore_ascii_case(&byte)))
}
