//! Temporal string interpretation. Grammar and identifiers are resolved
//! before observable options. Range checks and normalization follow them.

#![no_std]

use jillclimb_call::ErrorKind;
use jillclimb_temporal::{
    Calendar, Date, DateTime, Disambiguation, Instant, Offset, OffsetMatch, Overflow, Slots, Time,
    UtcOffset, Zone,
};
use jillclimb_temporal_object::Instance;
use jillclimb_temporal_parse::{Goal, Offset as ParsedOffset};

/// The string conversion selects both the grammar and the resulting class.
#[derive(Clone, Copy, Debug)]
pub enum Target {
    Instant,
    PlainDate,
    PlainDateTime,
    PlainTime,
    PlainMonthDay,
    PlainYearMonth,
    ZonedDateTime,
    RelativeTo,
}

/// Owned operands admitted before observable options. No reference to source
/// units survives a guest call and the caller cannot change the destination.
#[derive(Clone, Copy, Debug)]
pub struct Source(Operands);

impl Source {
    pub fn parse<E>(
        input: &[u16],
        target: Target,
        charge: impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Option<Self>, E> {
        let goal = match target {
            Target::Instant => Goal::Instant,
            Target::PlainDate | Target::PlainDateTime => Goal::DateTime,
            Target::PlainMonthDay => Goal::MonthDay,
            Target::PlainYearMonth => Goal::YearMonth,
            Target::PlainTime => Goal::Time,
            Target::ZonedDateTime => Goal::Zoned,
            Target::RelativeTo => Goal::RelativeTo,
        };
        let Some(parsed) = jillclimb_temporal_parse::parse(input, goal, charge)? else {
            return Ok(None);
        };
        Ok(Self::admit(target, parsed))
    }

    fn admit(target: Target, parsed: jillclimb_temporal_parse::Parsed<'_>) -> Option<Self> {
        let date = parsed.date;
        let calendar = || match parsed.calendar {
            Some(units) => Calendar::parse(units),
            None => Some(Calendar::Iso),
        };
        let operands = match target {
            Target::Instant => {
                let offset = match parsed.offset {
                    ParsedOffset::Z => UtcOffset::ZERO,
                    ParsedOffset::Numeric(expected) => expected.offset(),
                    ParsedOffset::Absent => return None,
                };
                Operands::Instant(
                    DateTime {
                        date,
                        time: parsed.time?,
                    },
                    offset,
                )
            }
            Target::PlainTime => Operands::PlainTime(parsed.time?),
            Target::PlainDate => Operands::PlainDate(date, calendar()?),
            Target::PlainDateTime => {
                let time = parsed.time.unwrap_or(Time::MIDNIGHT);
                Operands::PlainDateTime(DateTime { date, time }, calendar()?)
            }
            Target::PlainMonthDay => Operands::PlainMonthDay(date, calendar()?),
            Target::PlainYearMonth => Operands::PlainYearMonth(date, calendar()?),
            Target::RelativeTo if parsed.zone.is_none() => Operands::PlainDate(date, calendar()?),
            Target::RelativeTo | Target::ZonedDateTime => {
                let zone = Zone::parse(parsed.zone?)?;
                let clock = parsed.time.map(|time| (time, parsed.offset));
                Operands::Zoned(date, clock, zone, calendar()?)
            }
        };
        Some(Self(operands))
    }

    pub fn finish(self, settings: Settings) -> Result<Instance, ErrorKind> {
        let slots = match self.0 {
            Operands::Instant(dt, offset) => {
                let epoch = dt
                    .nanoseconds()
                    .checked_sub(i128::from(offset.nanoseconds()))
                    .ok_or(ErrorKind::Range)?;
                Slots::Instant(Instant::new(epoch).ok_or(ErrorKind::Range)?)
            }
            Operands::PlainDate(date, calendar) => Slots::PlainDate(date, calendar),
            Operands::PlainDateTime(dt, calendar) => Slots::PlainDateTime(dt, calendar),
            Operands::PlainTime(time) => Slots::PlainTime(time),
            Operands::PlainYearMonth(date, calendar) => {
                Instance::new(Slots::PlainYearMonth(date, calendar))?;
                Slots::PlainYearMonth(calendar.year_month(date).ok_or(ErrorKind::Range)?, calendar)
            }
            Operands::PlainMonthDay(date, calendar) => {
                if calendar != Calendar::Iso {
                    Instance::new(Slots::PlainDate(date, calendar))?;
                }
                let fields = calendar.fields(date);
                let reference = calendar
                    .month_day(fields.month_code, fields.day, Overflow::Constrain)
                    .ok_or(ErrorKind::Range)?;
                Slots::PlainMonthDay(reference, calendar)
            }
            Operands::Zoned(date, clock, zone, calendar) => {
                let instant = if let Some((time, offset)) = clock {
                    let dt = DateTime { date, time };
                    zone.resolve(dt, settings.disambiguation, settings.offset.apply(offset))
                } else {
                    zone.start_of_day(date)
                }
                .ok_or(ErrorKind::Range)?;
                Slots::ZonedDateTime(instant, zone, calendar)
            }
        };
        Instance::new(slots)
    }
}

#[derive(Clone, Copy, Debug)]
enum Operands {
    Instant(DateTime, UtcOffset),
    PlainDate(Date, Calendar),
    PlainDateTime(DateTime, Calendar),
    PlainTime(Time),
    PlainMonthDay(Date, Calendar),
    PlainYearMonth(Date, Calendar),
    Zoned(Date, Option<(Time, ParsedOffset)>, Zone, Calendar),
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
    pub fn zoned(self, dt: DateTime, zone: Zone, offset: Option<UtcOffset>) -> Option<Instant> {
        let offset = match offset {
            Some(offset) => ParsedOffset::Numeric(OffsetMatch::Exact(offset)),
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
    fn apply(self, offset: ParsedOffset) -> Offset {
        let expected = match offset {
            ParsedOffset::Absent => return Offset::Wall,
            ParsedOffset::Z => return Offset::Use(UtcOffset::ZERO),
            ParsedOffset::Numeric(expected) => expected,
        };
        match self {
            Self::Ignore => Offset::Wall,
            Self::Use => Offset::Use(expected.offset()),
            Self::Prefer => Offset::Prefer(expected),
            Self::Reject => Offset::Reject(expected),
        }
    }
}
