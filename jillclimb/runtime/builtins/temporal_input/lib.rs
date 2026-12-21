//! Temporal operands. The progress cursor survives guest calls, with
//! each supplied field converted before fetching the next one.

#![no_std]

use jillclimb_bigint_store::BigIntHost;
use jillclimb_call::ErrorKind;
use jillclimb_duration::{Duration, Unit};
use jillclimb_heap::HeapHost;
use jillclimb_policy::{Fault, Resource};
use jillclimb_temporal::{Calendar, DateTime, Slots, Time};
use jillclimb_temporal_fields::{DateTarget, Fields};
use jillclimb_temporal_object::{
    Class, Context, Error, Identifier, Instance, Integer, PendingOptions,
};
use jillclimb_temporal_read::{Cast, Request};
use jillclimb_temporal_source::{OffsetOption, Settings, Source, Target};
use jillclimb_value::{ObjectId, StringId, Value};

/// A comparison converts the left input before it can reject the right.
#[derive(Clone, Copy, Debug)]
pub enum Operand {
    Object(ObjectId),
    String(StringId),
    Invalid,
}

impl Operand {
    pub const fn new(value: Value) -> Self {
        match value {
            Value::Object(id) => Self::Object(id),
            Value::String(id) => Self::String(id),
            Value::Null
            | Value::Undefined
            | Value::Boolean(_)
            | Value::Number(_)
            | Value::Symbol(_)
            | Value::BigInt(_) => Self::Invalid,
        }
    }

    pub fn input<H>(self, cx: &mut Context<'_, H>, class: Class) -> Result<Input, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        Input::convert(cx, class, self, Mode::Full)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Input {
    data: Data,
    object: Option<ObjectId>,
    settings: Settings,
    class: Class,
    mode: Mode,
    stage: Stage,
    index: u8,
    any: bool,
}

impl Input {
    const fn prepare(
        class: Class,
        mode: Mode,
        object: Option<ObjectId>,
        data: Data,
        stage: Stage,
    ) -> Self {
        let offset = if matches!(mode, Mode::With) {
            OffsetOption::Prefer
        } else {
            OffsetOption::Reject
        };
        Self {
            data,
            object,
            settings: Settings::new(offset),
            class,
            mode,
            stage,
            index: 0,
            any: false,
        }
    }

    pub fn new<H>(
        cx: &mut Context<'_, H>,
        class: Class,
        value: Value,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        Operand::new(value).input(cx, class)
    }

    pub fn relative<H>(cx: &mut Context<'_, H>, value: Value) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        Self::convert(
            cx,
            Class::ZonedDateTime,
            Operand::new(value),
            Mode::Relative,
        )
    }

    fn convert<H>(
        cx: &mut Context<'_, H>,
        class: Class,
        value: Operand,
        mode: Mode,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        if let Operand::String(id) = value {
            let data = Data::parse(cx, class, mode, id)?;
            return Ok(Self::prepare(class, mode, None, data, Stage::Options));
        }
        let Operand::Object(id) = value else {
            return Err(ErrorKind::Type.into());
        };
        let value = Value::Object(id);
        let mut calendar = None;
        if let Some(instance) = cx.instance(value)? {
            if let Some(data) = Data::copy(class, mode, instance) {
                return Ok(Self::prepare(class, mode, None, data, Stage::Options));
            }
            if let Instance::Value(t) = instance {
                calendar = t.slots().calendar();
            }
        }
        let dated = |target| match calendar {
            Some(c) => (Data::Fields(Fields::dated(c, target)), Stage::Fields),
            None => (Data::AwaitCalendar(target), Stage::Calendar),
        };
        let (data, stage) = match class {
            Class::Duration => (Data::Duration([0.0; 10]), Stage::Fields),
            Class::Instant => (Data::AwaitString, Stage::String),
            Class::PlainTime => (Data::Fields(Fields::clock()), Stage::Fields),
            Class::PlainDate => dated(DateTarget::Date),
            Class::PlainDateTime => dated(DateTarget::DateTime),
            Class::PlainYearMonth => dated(DateTarget::YearMonth),
            Class::PlainMonthDay => dated(DateTarget::MonthDay),
            Class::ZonedDateTime if mode == Mode::Relative => dated(DateTarget::Relative),
            Class::ZonedDateTime => dated(DateTarget::Zoned),
        };
        Ok(Self::prepare(class, mode, Some(id), data, stage))
    }

    pub fn partial<H>(
        cx: &Context<'_, H>,
        instance: Instance,
        value: Value,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let Value::Object(id) = value else {
            return Err(ErrorKind::Type.into());
        };
        let class = instance.class();
        let (data, stage) = match instance {
            Instance::Duration(d) => (Data::Duration(d.fields()), Stage::Fields),
            Instance::Value(t) => {
                if let Some(Instance::Value(arg)) = cx.instance(value)?
                    && !matches!(arg.slots(), Slots::Instant(_))
                {
                    return Err(ErrorKind::Type.into());
                }
                let fields = Fields::partial(t.slots()).ok_or(Fault::InvalidState)?;
                (Data::Fields(fields), Stage::NoCalendar)
            }
        };
        Ok(Self::prepare(class, Mode::With, Some(id), data, stage))
    }

    pub fn to_date(slots: Slots, item: Value) -> Result<Self, ErrorKind> {
        let Value::Object(id) = item else {
            return Err(ErrorKind::Type);
        };
        let fields = Fields::to_date(slots).ok_or(ErrorKind::Type)?;
        let mode = if matches!(slots, Slots::PlainYearMonth(..)) {
            Mode::Day
        } else {
            Mode::Year
        };
        Ok(Self::prepare(
            Class::PlainDate,
            mode,
            Some(id),
            Data::Fields(fields),
            Stage::Fields,
        ))
    }

    pub const fn class(&self) -> Class {
        self.class
    }

    /// Accept a completed read, then request the next one. The options
    /// argument is validated only after the operand's fields are prepared.
    pub fn advance<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        opts: PendingOptions,
        value: Option<Value>,
    ) -> Result<Option<Request>, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        if let Some(value) = value {
            self.accept(cx, value)?;
        }
        if self.stage == Stage::Fields {
            while let Some(key) = self.key() {
                if self.include(key) {
                    let cast = match key {
                        "era" => Cast::Text,
                        "monthCode" | "offset" => Cast::StrictString,
                        "timeZone" => Cast::Raw,
                        _ => Cast::Number,
                    };
                    return Ok(Some(Request::Property(
                        self.object.ok_or(Fault::InvalidState)?,
                        key,
                        cast,
                    )));
                }
                self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
            }
            if !self.any
                && (self.mode == Mode::With
                    || matches!(self.class, Class::Duration | Class::PlainTime))
            {
                return Err(ErrorKind::Type.into());
            }
            self.index = 0;
            self.stage = Stage::Options;
        }
        if self.stage == Stage::Options {
            if let Some(key) = self.key()
                && let Some(id) = opts?
            {
                return Ok(Some(Request::Property(id, key, Cast::Text)));
            }
            return Ok(None);
        }
        let id = self.object.ok_or(Fault::InvalidState)?;
        if self.stage == Stage::String {
            return Ok(Some(Request::String(id)));
        }
        let key = if self.stage == Stage::NoZone {
            "timeZone"
        } else {
            "calendar"
        };
        Ok(Some(Request::Property(id, key, Cast::Raw)))
    }

    fn accept<H>(&mut self, cx: &mut Context<'_, H>, value: Value) -> Result<(), Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let absent = matches!(value, Value::Undefined);
        match self.stage {
            Stage::NoCalendar | Stage::NoZone => {
                if !absent {
                    return Err(ErrorKind::Type.into());
                }
                self.stage = if self.stage == Stage::NoCalendar {
                    Stage::NoZone
                } else {
                    Stage::Fields
                };
            }
            Stage::String => {
                let Value::String(id) = value else {
                    return Err(ErrorKind::Type.into());
                };
                self.data = Data::parse(cx, self.class, self.mode, id)?;
                self.stage = Stage::Options;
            }
            Stage::Calendar => {
                let Data::AwaitCalendar(target) = self.data else {
                    return Err(Fault::InvalidState.into());
                };
                let calendar = if absent {
                    Calendar::Iso
                } else {
                    cx.calendar(value, Identifier::Like)?
                };
                self.data = Data::Fields(Fields::dated(calendar, target));
                self.stage = Stage::Fields;
            }
            Stage::Fields => {
                let key = self.key().ok_or(Fault::InvalidState)?;
                if !absent {
                    self.any = true;
                    match &mut self.data {
                        Data::Fields(fields) => fields.set(cx, key, value)?,
                        Data::Duration(fields) => {
                            let i = Unit::ALL
                                .iter()
                                .position(|u| u.plural() == key)
                                .ok_or(Fault::InvalidState)?;
                            *fields.get_mut(i).ok_or(Fault::InvalidState)? =
                                cx.integer(value, Integer::Exact)?;
                        }
                        Data::AwaitString
                        | Data::AwaitCalendar(_)
                        | Data::Copy(_)
                        | Data::Text(_) => return Err(Fault::InvalidState.into()),
                    }
                } else if key == "timeZone" && self.mode == Mode::Full {
                    return Err(ErrorKind::Type.into());
                }
                self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
            }
            Stage::Options => {
                if !absent {
                    match self.key().ok_or(Fault::InvalidState)? {
                        "overflow" => self.settings.overflow = cx.overflow(value)?,
                        "disambiguation" => {
                            self.settings.disambiguation = cx.disambiguation(value)?
                        }
                        "offset" => {
                            self.settings.offset = cx.keyword(
                                value,
                                &[
                                    ("ignore", OffsetOption::Ignore),
                                    ("use", OffsetOption::Use),
                                    ("reject", OffsetOption::Reject),
                                    ("prefer", OffsetOption::Prefer),
                                ],
                            )?
                        }
                        _ => return Err(Fault::InvalidState.into()),
                    }
                }
                self.index = self.index.checked_add(1).ok_or(Fault::Overflow)?;
            }
        }
        Ok(())
    }

    fn key(&self) -> Option<&'static str> {
        let names: &[&str] = if self.stage == Stage::Options {
            if matches!(self.class, Class::Instant | Class::Duration) {
                &[]
            } else if self.class == Class::ZonedDateTime {
                &["disambiguation", "offset", "overflow"]
            } else {
                &["overflow"]
            }
        } else if self.mode == Mode::Day {
            &["day"]
        } else if self.mode == Mode::Year {
            &["era", "eraYear", "year"]
        } else {
            match self.class {
                Class::Instant => &[],
                Class::PlainDate | Class::PlainMonthDay => {
                    &["day", "era", "eraYear", "month", "monthCode", "year"]
                }
                Class::PlainYearMonth => &["era", "eraYear", "month", "monthCode", "year"],
                Class::PlainTime => &[
                    "hour",
                    "microsecond",
                    "millisecond",
                    "minute",
                    "nanosecond",
                    "second",
                ],
                Class::Duration => &[
                    "days",
                    "hours",
                    "microseconds",
                    "milliseconds",
                    "minutes",
                    "months",
                    "nanoseconds",
                    "seconds",
                    "weeks",
                    "years",
                ],
                Class::PlainDateTime | Class::ZonedDateTime => &[
                    "day",
                    "era",
                    "eraYear",
                    "hour",
                    "microsecond",
                    "millisecond",
                    "minute",
                    "month",
                    "monthCode",
                    "nanosecond",
                    "offset",
                    "second",
                    "timeZone",
                    "year",
                ],
            }
        };
        names.get(usize::from(self.index)).copied()
    }

    fn include(&self, key: &str) -> bool {
        match key {
            "era" | "eraYear" => matches!(&self.data,Data::Fields(f) if f.supports_era()),
            "offset" => self.class == Class::ZonedDateTime,
            "timeZone" => self.class == Class::ZonedDateTime && self.mode != Mode::With,
            _ => true,
        }
    }

    pub fn finish<H>(&self, cx: &Context<'_, H>) -> Result<Instance, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        match &self.data {
            Data::AwaitString | Data::AwaitCalendar(_) => Err(Fault::InvalidState.into()),
            Data::Copy(slots) => Ok(Instance::new(*slots)?),
            Data::Duration(fields) => Ok(Instance::Duration(
                Duration::new(*fields).ok_or(ErrorKind::Range)?,
            )),
            Data::Text(source) => Ok(source.finish(self.settings)?),
            Data::Fields(fields) => fields.finish(cx, self.settings),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Data {
    AwaitString,
    AwaitCalendar(DateTarget),
    Copy(Slots),
    Duration([f64; 10]),
    Text(Source),
    Fields(Fields),
}

impl Data {
    /// Use slots only for the source classes listed by the conversion.
    /// Other branded values still participate in observable field reads.
    fn copy(class: Class, mode: Mode, instance: Instance) -> Option<Self> {
        if class == instance.class() {
            return Some(match instance {
                Instance::Duration(d) => Self::Duration(d.fields()),
                Instance::Value(t) => Self::Copy(t.slots()),
            });
        }
        let Instance::Value(t) = instance else {
            return None;
        };
        let target = if mode == Mode::Relative {
            Class::PlainDate
        } else {
            class
        };
        let slots = match (target, t.slots()) {
            (Class::Instant, Slots::ZonedDateTime(i, ..)) => Slots::Instant(i),
            (Class::PlainTime, Slots::PlainDateTime(dt, _)) => Slots::PlainTime(dt.time),
            (Class::PlainTime, Slots::ZonedDateTime(i, z, _)) => Slots::PlainTime(z.local(i)?.time),
            (Class::PlainDate, slots @ Slots::PlainDate(..)) => slots,
            (Class::PlainDate, Slots::PlainDateTime(dt, c)) => Slots::PlainDate(dt.date, c),
            (Class::PlainDate, Slots::ZonedDateTime(i, z, c)) => {
                Slots::PlainDate(z.local(i)?.date, c)
            }
            (Class::PlainDateTime, Slots::PlainDate(date, c)) => Slots::PlainDateTime(
                DateTime {
                    date,
                    time: Time::MIDNIGHT,
                },
                c,
            ),
            (Class::PlainDateTime, Slots::ZonedDateTime(i, z, c)) => {
                Slots::PlainDateTime(z.local(i)?, c)
            }
            _ => return None,
        };
        Some(Self::Copy(slots))
    }

    fn parse<H>(
        cx: &mut Context<'_, H>,
        class: Class,
        mode: Mode,
        id: StringId,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let units = cx.heap.string(id)?;
        let charge = |n| cx.budget.charge(cx.host, Resource::Fuel, n);
        let target = match class {
            Class::Duration => {
                let d = jillclimb_duration_string::parse(units, charge)?.ok_or(ErrorKind::Range)?;
                return Ok(Self::Duration(d.fields()));
            }
            Class::Instant => Target::Instant,
            Class::PlainDate => Target::PlainDate,
            Class::PlainDateTime => Target::PlainDateTime,
            Class::PlainMonthDay => Target::PlainMonthDay,
            Class::PlainYearMonth => Target::PlainYearMonth,
            Class::PlainTime => Target::PlainTime,
            Class::ZonedDateTime if mode == Mode::Relative => Target::RelativeTo,
            Class::ZonedDateTime => Target::ZonedDateTime,
        };
        Ok(Self::Text(
            Source::parse(units, target, charge)?.ok_or(ErrorKind::Range)?,
        ))
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Full,
    With,
    Day,
    Year,
    Relative,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Calendar,
    NoCalendar,
    NoZone,
    String,
    Fields,
    Options,
}
