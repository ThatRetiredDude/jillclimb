//! Collected Temporal calendar and clock fields. No guest property is
//! re-read when an operation resumes or a partial update is merged.

#![no_std]

use core::num::NonZeroU32;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_calendar_fields::{CalendarFields, Kind};
use jillclimb_call::ErrorKind;
use jillclimb_heap::HeapHost;
use jillclimb_temporal::{
    Calendar, Date, DateTime, MonthCode, Overflow, Slots, Time, UtcOffset, Zone,
};
use jillclimb_temporal_object::{Context, Error, Identifier, Instance, Integer};
use jillclimb_temporal_source::Settings;
use jillclimb_value::{StringId, Value};

const CLOCK: [&str; 6] = [
    "hour",
    "minute",
    "second",
    "millisecond",
    "microsecond",
    "nanosecond",
];

#[derive(Clone, Copy, Debug)]
pub struct Fields {
    calendar: Calendar,
    target: Option<DateTarget>,
    base: Option<Date>,
    era: Option<StringId>,
    era_year: Option<i32>,
    year: Option<i32>,
    month_code: Option<MonthCode>,
    month: Option<NonZeroU32>,
    day: Option<NonZeroU32>,
    clock: [i16; 6],
    offset: Option<UtcOffset>,
    zone: Option<Zone>,
}

impl Fields {
    pub const fn clock() -> Self {
        Self::new(Calendar::Iso, None)
    }

    pub const fn dated(calendar: Calendar, target: DateTarget) -> Self {
        Self::new(calendar, Some(target))
    }

    const fn new(calendar: Calendar, target: Option<DateTarget>) -> Self {
        Self {
            target,
            calendar,
            base: None,
            era: None,
            era_year: None,
            year: None,
            month_code: None,
            month: None,
            day: None,
            clock: [0; 6],
            offset: None,
            zone: None,
        }
    }

    /// Preserve the original date, clock and offset for a partial update.
    pub fn partial(slots: Slots) -> Option<Self> {
        let (mut fields, dt) = match slots {
            Slots::PlainDate(date, c) => return Some(Self::base(date, c, DateTarget::Date)),
            Slots::PlainYearMonth(date, c) => {
                return Some(Self::base(date, c, DateTarget::YearMonth));
            }
            Slots::PlainMonthDay(date, c) => {
                return Some(Self::base(date, c, DateTarget::MonthDay));
            }
            Slots::PlainTime(time) => {
                let mut fields = Self::clock();
                fields.set_time(time)?;
                return Some(fields);
            }
            Slots::PlainDateTime(dt, c) => (Self::dated(c, DateTarget::DateTime), dt),
            Slots::ZonedDateTime(i, z, c) => {
                let mut fields = Self::dated(c, DateTarget::Zoned);
                fields.offset = Some(z.offset_at(i)?);
                fields.zone = Some(z);
                (fields, z.local(i)?)
            }
            Slots::Instant(_) => return None,
        };
        fields.base = Some(dt.date);
        fields.set_time(dt.time)?;
        Some(fields)
    }

    /// Supply exactly the fields belonging to a year-month or month-day.
    pub fn to_date(slots: Slots) -> Option<Self> {
        let (Slots::PlainYearMonth(date, c) | Slots::PlainMonthDay(date, c)) = slots else {
            return None;
        };
        let old = c.fields(date);
        let mut fields = Self::dated(c, DateTarget::Date);
        fields.month_code = Some(old.month_code);
        if matches!(slots, Slots::PlainYearMonth(..)) {
            fields.year = Some(old.year);
        } else {
            fields.day = Some(NonZeroU32::new(old.day)?);
        }
        Some(fields)
    }

    const fn base(date: Date, c: Calendar, target: DateTarget) -> Self {
        let mut fields = Self::dated(c, target);
        fields.base = Some(date);
        fields
    }

    pub const fn supports_era(&self) -> bool {
        self.calendar.supports_era()
    }

    fn set_time(&mut self, time: Time) -> Option<()> {
        for (component, n) in self.clock.iter_mut().zip(time.fields()) {
            *component = i16::try_from(n).ok()?;
        }
        Some(())
    }

    /// Validate each supplied field before any subsequent property read.
    pub fn set<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        key: &str,
        value: Value,
    ) -> Result<(), Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        match key {
            "timeZone" => self.zone = Some(cx.zone(value, Identifier::Like)?),
            "monthCode" | "era" | "offset" => {
                let Value::String(id) = value else {
                    return Err(ErrorKind::Type.into());
                };
                let units = cx.heap.string(id)?;
                if key == "monthCode" {
                    self.month_code = Some(MonthCode::parse(units).ok_or(ErrorKind::Range)?);
                } else if key == "offset" {
                    self.offset =
                        Some(jillclimb_temporal_parse::offset(units).ok_or(ErrorKind::Range)?);
                } else {
                    self.era = Some(id);
                }
            }
            _ => {
                let number = cx.integer(value, Integer::Truncated)?;
                self.set_number(key, number)?;
            }
        }
        Ok(())
    }

    fn set_number(&mut self, key: &str, mut n: f64) -> Result<(), ErrorKind> {
        if key == "year"
            && self.target == Some(DateTarget::MonthDay)
            && self.calendar == Calendar::Iso
        {
            // Only leap status matters, even for years outside i32.
            n %= 400.0;
        }
        // All valid years and era years fit i32. A larger month or day
        // either constrains to the last one or exceeds the upper bound.
        let integer = jillclimb_binary::to_int32(n.clamp(f64::from(i32::MIN), f64::from(i32::MAX)));
        match key {
            "year" => self.year = Some(integer),
            "eraYear" => self.era_year = Some(integer),
            "day" | "month" => {
                let value = u32::try_from(integer).map_err(|_| ErrorKind::Range)?;
                let value = NonZeroU32::new(value).ok_or(ErrorKind::Range)?;
                if key == "day" {
                    self.day = Some(value);
                } else {
                    self.month = Some(value);
                }
            }
            _ => {
                // -1 and 1000 retain the direction of overflow for every
                // clock field. Regulation waits for the overflow option.
                let i = CLOCK
                    .iter()
                    .position(|&name| name == key)
                    .ok_or(ErrorKind::Type)?;
                let part = self.clock.get_mut(i).ok_or(ErrorKind::Type)?;
                *part = i16::try_from(integer.clamp(-1, 1000)).map_err(|_| ErrorKind::Range)?;
            }
        }
        Ok(())
    }

    fn time(&self, overflow: Overflow) -> Option<Time> {
        let mut fields = [0; 6];
        for ((field, n), radix) in fields.iter_mut().zip(self.clock).zip(Time::RADICES) {
            let value = u32::try_from(n.max(0)).ok()?;
            if overflow == Overflow::Reject && (n < 0 || value >= radix) {
                return None;
            }
            *field = value.min(radix.checked_sub(1)?);
        }
        Time::new(fields)
    }

    pub fn finish<H>(
        &self,
        cx: &Context<'_, H>,
        settings: Settings,
    ) -> Result<Instance, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let overflow = settings.overflow;
        let Some(target) = self.target else {
            let time = self.time(overflow).ok_or(ErrorKind::Range)?;
            return Ok(Instance::new(Slots::PlainTime(time))?);
        };
        let kind = match target {
            DateTarget::YearMonth => Kind::YearMonth,
            DateTarget::MonthDay => Kind::MonthDay,
            DateTarget::Date | DateTarget::DateTime | DateTarget::Zoned | DateTarget::Relative => {
                Kind::Date
            }
        };
        let fields = CalendarFields {
            era: self.era.map(|id| cx.heap.string(id)).transpose()?,
            era_year: self.era_year,
            year: self.year,
            month_code: self.month_code,
            month: self.month.map(NonZeroU32::get),
            day: self.day.map(NonZeroU32::get),
        };
        let c = self.calendar;
        let date = fields
            .resolve(c, kind, overflow, self.base)
            .map_err(|e| match e {
                jillclimb_calendar_fields::Error::Type => ErrorKind::Type,
                jillclimb_calendar_fields::Error::Range => ErrorKind::Range,
            })?;
        let result = match target {
            DateTarget::YearMonth => Slots::PlainYearMonth(date, c),
            DateTarget::MonthDay => Slots::PlainMonthDay(date, c),
            DateTarget::Date => Slots::PlainDate(date, c),
            DateTarget::DateTime => {
                let time = self.time(overflow).ok_or(ErrorKind::Range)?;
                Slots::PlainDateTime(DateTime { date, time }, c)
            }
            DateTarget::Zoned | DateTarget::Relative => {
                let time = self.time(overflow).ok_or(ErrorKind::Range)?;
                if let Some(zone) = self.zone {
                    let instant = settings
                        .zoned(DateTime { date, time }, zone, self.offset)
                        .ok_or(ErrorKind::Range)?;
                    Slots::ZonedDateTime(instant, zone, c)
                } else if target == DateTarget::Relative {
                    Slots::PlainDate(date, c)
                } else {
                    return Err(ErrorKind::Type.into());
                }
            }
        };
        Ok(Instance::new(result)?)
    }
}

/// Calendar property bag conversion. ISO month-day years need only leap status.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DateTarget {
    Date,
    DateTime,
    YearMonth,
    MonthDay,
    Zoned,
    Relative,
}
