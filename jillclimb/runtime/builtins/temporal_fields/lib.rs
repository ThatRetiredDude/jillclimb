//! Collected Temporal calendar and clock fields. No guest property is
//! re-read when an operation resumes or a partial update is merged.

#![no_std]
#![forbid(unsafe_code)]

use core::num::NonZeroU32;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_calendar_fields::{CalendarFields, Kind};
use jillclimb_call::ErrorKind;
use jillclimb_heap::HeapHost;
use jillclimb_policy::Fault;
use jillclimb_temporal::{Calendar, Date, DateTime, MonthCode, Overflow, Slots, Time, Zone};
use jillclimb_temporal_object::{Class, Context, Error, Identifier, Instance, Integer};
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
    pub calendar: Calendar,
    base: Option<Date>,
    era: Option<StringId>,
    era_year: Option<i32>,
    year: Option<i32>,
    month_code: Option<MonthCode>,
    month: Option<NonZeroU32>,
    day: Option<NonZeroU32>,
    clock: [i16; 6],
    offset: Option<i64>,
    zone: Option<Zone>,
}

impl Fields {
    pub const fn new(calendar: Calendar) -> Self {
        Self {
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
        let mut fields = Self::new(slots.calendar().unwrap_or(Calendar::Iso));
        let dt = match slots {
            Slots::PlainDate(date, _)
            | Slots::PlainYearMonth(date, _)
            | Slots::PlainMonthDay(date, _) => {
                fields.base = Some(date);
                return Some(fields);
            }
            Slots::PlainTime(time) => {
                fields.set_time(time)?;
                return Some(fields);
            }
            Slots::PlainDateTime(dt, _) => dt,
            Slots::ZonedDateTime(i, z, _) => {
                fields.offset = Some(z.offset_at(i));
                fields.zone = Some(z);
                z.local(i)?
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
        let mut fields = Self::new(c);
        fields.month_code = Some(old.month_code);
        if matches!(slots, Slots::PlainYearMonth(..)) {
            fields.year = Some(old.year);
        } else {
            fields.day = Some(NonZeroU32::new(old.day)?);
        }
        Some(fields)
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
        class: Class,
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
                self.set_number(class, key, number)?;
            }
        }
        Ok(())
    }

    fn set_number(&mut self, class: Class, key: &str, mut n: f64) -> Result<(), ErrorKind> {
        if key == "year" && class == Class::PlainMonthDay && self.calendar == Calendar::Iso {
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
        class: Class,
        settings: Settings,
        relative: bool,
    ) -> Result<Instance, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let overflow = settings.overflow;
        if class == Class::PlainTime {
            let time = self.time(overflow).ok_or(ErrorKind::Range)?;
            return Ok(Instance::new(Slots::PlainTime(time))?);
        }
        let kind = match class {
            Class::PlainYearMonth => Kind::YearMonth,
            Class::PlainMonthDay => Kind::MonthDay,
            Class::PlainDate | Class::PlainDateTime | Class::ZonedDateTime => Kind::Date,
            Class::Instant | Class::PlainTime | Class::Duration => {
                return Err(Fault::InvalidState.into());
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
        let result = match class {
            Class::PlainYearMonth => Slots::PlainYearMonth(date, c),
            Class::PlainMonthDay => Slots::PlainMonthDay(date, c),
            Class::PlainDate => Slots::PlainDate(date, c),
            Class::PlainDateTime | Class::ZonedDateTime => {
                let time = self.time(overflow).ok_or(ErrorKind::Range)?;
                let dt = DateTime { date, time };
                if let Some(zone) = self.zone {
                    let instant = settings
                        .zoned(dt, zone, self.offset)
                        .ok_or(ErrorKind::Range)?;
                    Slots::ZonedDateTime(instant, zone, c)
                } else if relative {
                    Slots::PlainDate(date, c)
                } else if class == Class::PlainDateTime {
                    Slots::PlainDateTime(dt, c)
                } else {
                    return Err(ErrorKind::Type.into());
                }
            }
            Class::Instant | Class::PlainTime | Class::Duration => {
                return Err(Fault::InvalidState.into());
            }
        };
        Ok(Instance::new(result)?)
    }
}
