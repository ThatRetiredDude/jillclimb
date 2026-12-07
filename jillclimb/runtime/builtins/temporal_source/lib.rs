//! Temporal string interpretation. Grammar and identifiers are resolved
//! before observable options. Range checks and normalization follow them.

#![no_std]
#![forbid(unsafe_code)]

use jillclimb_call::ErrorKind;
use jillclimb_temporal::{
    Calendar, Date, DateTime, Disambiguation, Instant, Offset, OffsetMatch, Overflow, Slots, Time,
    Zone,
};
use jillclimb_temporal_object::{Class, Instance};
use jillclimb_temporal_parse::Offset as ParsedOffset;

pub use jillclimb_temporal_parse::Goal;

/// Parsed, owned fields. No reference to source units survives a guest call.
#[derive(Clone, Copy, Debug)]
pub struct Source {
    date: Date,
    time: Option<Time>,
    offset: ParsedOffset,
    calendar: Calendar,
    zone: Option<Zone>,
}

impl Source {
    pub fn parse<E>(
        input: &[u16],
        goal: Goal,
        charge: impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Option<Self>, E> {
        let Some(parsed) = jillclimb_temporal_parse::parse(input, goal, charge)? else {
            return Ok(None);
        };
        let zone = if matches!(goal, Goal::Zoned | Goal::RelativeTo)
            && let Some(units) = parsed.zone
        {
            let Some(zone) = Zone::parse(units) else {
                return Ok(None);
            };
            Some(zone)
        } else {
            None
        };
        let calendar = if !matches!(goal, Goal::Instant | Goal::Time)
            && let Some(units) = parsed.calendar
        {
            let Some(calendar) = Calendar::parse(units) else {
                return Ok(None);
            };
            calendar
        } else {
            Calendar::Iso
        };
        let time = if let Some(ns) = parsed.time {
            let Some(time) = Time::from_nanoseconds(ns) else {
                return Ok(None);
            };
            Some(time)
        } else {
            None
        };
        Ok(Some(Self {
            date: parsed.date,
            time,
            offset: parsed.offset,
            calendar,
            zone,
        }))
    }

    /// The caller selects the relative target from the presence of a zone.
    pub const fn relative_class(self) -> Class {
        if self.zone.is_some() {
            Class::ZonedDateTime
        } else {
            Class::PlainDate
        }
    }

    pub fn finish(self, class: Class, settings: Settings) -> Result<Instance, ErrorKind> {
        let Self {
            date,
            time,
            offset,
            calendar,
            zone,
        } = self;
        let dt = DateTime {
            date,
            time: time.unwrap_or(Time::MIDNIGHT),
        };
        let slots = match class {
            Class::Instant => {
                let ns = match offset {
                    ParsedOffset::Z => 0,
                    ParsedOffset::Numeric { nanoseconds, .. } => nanoseconds,
                    ParsedOffset::Absent => return Err(ErrorKind::Range),
                };
                let epoch = dt
                    .nanoseconds()
                    .checked_sub(i128::from(ns))
                    .ok_or(ErrorKind::Range)?;
                Slots::Instant(Instant::new(epoch).ok_or(ErrorKind::Range)?)
            }
            Class::PlainDate => Slots::PlainDate(date, calendar),
            Class::PlainDateTime => Slots::PlainDateTime(dt, calendar),
            Class::PlainTime => Slots::PlainTime(time.ok_or(ErrorKind::Range)?),
            Class::PlainYearMonth => {
                Instance::new(Slots::PlainYearMonth(date, calendar))?;
                Slots::PlainYearMonth(calendar.year_month(date).ok_or(ErrorKind::Range)?, calendar)
            }
            Class::PlainMonthDay => {
                if calendar != Calendar::Iso {
                    Instance::new(Slots::PlainDate(date, calendar))?;
                }
                let fields = calendar.fields(date);
                let reference = calendar
                    .month_day(fields.month_code, fields.day, Overflow::Constrain)
                    .ok_or(ErrorKind::Range)?;
                Slots::PlainMonthDay(reference, calendar)
            }
            Class::ZonedDateTime => {
                let zone = zone.ok_or(ErrorKind::Range)?;
                let instant = if time.is_some() {
                    zone.resolve(dt, settings.disambiguation, settings.offset.apply(offset))
                } else {
                    zone.start_of_day(date)
                }
                .ok_or(ErrorKind::Range)?;
                Slots::ZonedDateTime(instant, zone, calendar)
            }
            Class::Duration => return Err(ErrorKind::Type),
        };
        Instance::new(slots)
    }
}

/// Policies for field overflow, local time ambiguity and offset mismatches.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    pub overflow: Overflow,
    pub disambiguation: Disambiguation,
    pub offset: OffsetOption,
}

impl Settings {
    pub const fn new(offset: OffsetOption) -> Self {
        Self {
            overflow: Overflow::Constrain,
            disambiguation: Disambiguation::Compatible,
            offset,
        }
    }

    /// An offset supplied as a property always requests exact matching.
    pub fn zoned(self, dt: DateTime, zone: Zone, offset: Option<i64>) -> Option<Instant> {
        let offset = match offset {
            Some(nanoseconds) => ParsedOffset::Numeric {
                nanoseconds,
                has_seconds: true,
            },
            None => ParsedOffset::Absent,
        };
        zone.resolve(dt, self.disambiguation, self.offset.apply(offset))
    }
}

#[derive(Clone, Copy, Debug)]
pub enum OffsetOption {
    Ignore,
    Prefer,
    Reject,
    Use,
}

impl OffsetOption {
    const fn apply(self, offset: ParsedOffset) -> Offset {
        let (ns, exact) = match offset {
            ParsedOffset::Absent => return Offset::Wall,
            ParsedOffset::Z => return Offset::Use(0),
            ParsedOffset::Numeric {
                nanoseconds,
                has_seconds,
            } => (nanoseconds, has_seconds),
        };
        let expected = if exact {
            OffsetMatch::Exact(ns)
        } else {
            OffsetMatch::Minutes(ns)
        };
        match self {
            Self::Ignore => Offset::Wall,
            Self::Use => Offset::Use(ns),
            Self::Prefer => Offset::Prefer(expected),
            Self::Reject => Offset::Reject(expected),
        }
    }
}
