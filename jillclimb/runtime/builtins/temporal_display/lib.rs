//! Ordered option reads and rounding for Temporal string conversion.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_binary::to_uint32;
use jillclimb_call::ErrorKind;
use jillclimb_duration::Unit;
use jillclimb_heap::HeapHost;
use jillclimb_policy::Fault;
use jillclimb_temporal::Slots;
use jillclimb_temporal_format::{Display, Options, Precision};
use jillclimb_temporal_math::{Rounding, RoundingMode};
use jillclimb_temporal_object::{Class, Context, Error, Identifier, Instance};
use jillclimb_temporal_read::{Cast, Request};
use jillclimb_value::{ObjectId, Value};

const MAX_UNITS: usize =
    if jillclimb_duration_string::MAX_UNITS > jillclimb_temporal_format::MAX_UNITS {
        jillclimb_duration_string::MAX_UNITS
    } else {
        jillclimb_temporal_format::MAX_UNITS
    };

/// The VM completes each getter and coercion before supplying its value.
/// Only the receiver's class and resolved options survive guest calls.
#[derive(Clone, Copy, Debug)]
pub struct State {
    class: Class,
    object: Option<ObjectId>,
    remaining: &'static [Field],
    options: Options,
    mode: RoundingMode,
    smallest: Smallest,
}

impl State {
    /// `toJSON` supplies undefined regardless of arguments.
    pub fn new(class: Class, options: Value) -> Result<Self, ErrorKind> {
        let object = jillclimb_temporal_object::options(options)?;
        Ok(Self {
            class,
            object,
            remaining: if object.is_some() {
                Field::order(class)
            } else {
                &[]
            },
            options: Options::default(),
            mode: RoundingMode::Trunc,
            smallest: Smallest::Unset,
        })
    }

    pub fn next(&self) -> Option<Request> {
        Some(self.remaining.first()?.request(self.object?))
    }

    pub fn accept<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        value: Value,
    ) -> Result<(), Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let (&field, rest) = self.remaining.split_first().ok_or(Fault::InvalidState)?;
        if !matches!(value, Value::Undefined) {
            match field {
                Field::Calendar => {
                    self.options.calendar = cx.keyword(
                        value,
                        &[
                            ("auto", Display::Auto),
                            ("never", Display::Never),
                            ("always", Display::Always),
                            ("critical", Display::Critical),
                        ],
                    )?;
                }
                Field::Digits => {
                    if let Value::Number(n) = value {
                        // Floor(n) is in 0..=9 exactly when 0 <= n < 10.
                        if !(0.0..10.0).contains(&n) {
                            return Err(ErrorKind::Range.into());
                        }
                        let digits = u8::try_from(to_uint32(n)).map_err(|_| Fault::InvalidState)?;
                        self.options.precision = Precision::Digits(digits);
                    } else {
                        cx.keyword(value, &[("auto", ())])?;
                    }
                }
                Field::Offset => {
                    self.options.offset = cx.keyword(value, &[("auto", true), ("never", false)])?;
                }
                Field::Mode => {
                    let Value::String(id) = value else {
                        return Err(Fault::InvalidState.into());
                    };
                    self.mode = RoundingMode::parse(cx.heap.string(id)?).ok_or(ErrorKind::Range)?;
                }
                Field::Smallest => {
                    let Value::String(id) = value else {
                        return Err(Fault::InvalidState.into());
                    };
                    let text = cx.heap.string(id)?;
                    self.smallest = if text.iter().copied().eq("auto".encode_utf16()) {
                        Smallest::Auto
                    } else {
                        Smallest::Unit(Unit::parse(text).ok_or(ErrorKind::Range)?)
                    };
                }
                Field::Zone => {
                    // Instant reads timeZone before validating the unit
                    // category, then resolves the identifier afterwards.
                    self.precision()?;
                    self.options.instant_zone = Some(cx.zone(value, Identifier::Like)?);
                }
                Field::ZoneName => {
                    self.options.time_zone = cx.keyword(
                        value,
                        &[
                            ("auto", Display::Auto),
                            ("never", Display::Never),
                            ("critical", Display::Critical),
                        ],
                    )?;
                }
            }
        }
        self.remaining = rest;
        Ok(())
    }

    /// Publish a string only after the last option and successful rounding.
    pub async fn finish<H>(
        &self,
        cx: &mut Context<'_, H>,
        receiver: Instance,
    ) -> Result<Value, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        if !self.remaining.is_empty() || receiver.class() != self.class {
            return Err(Fault::InvalidState.into());
        }
        let options = Options {
            precision: self.precision()?,
            ..self.options
        };
        let scratch = pin!([0; MAX_UNITS]);
        let text =
            render(receiver, options, self.mode, scratch.get_mut()).ok_or(ErrorKind::Range)?;
        Ok(pin!(cx.text(text)).await?)
    }

    fn precision(&self) -> Result<Precision, ErrorKind> {
        match self.smallest {
            Smallest::Unset => Ok(self.options.precision),
            Smallest::Auto
            | Smallest::Unit(Unit::Year | Unit::Month | Unit::Week | Unit::Day | Unit::Hour) => {
                Err(ErrorKind::Range)
            }
            Smallest::Unit(Unit::Minute) if self.class == Class::Duration => Err(ErrorKind::Range),
            Smallest::Unit(Unit::Minute) => Ok(Precision::Minute),
            Smallest::Unit(Unit::Second) => Ok(Precision::Digits(0)),
            Smallest::Unit(Unit::Millisecond) => Ok(Precision::Digits(3)),
            Smallest::Unit(Unit::Microsecond) => Ok(Precision::Digits(6)),
            Smallest::Unit(Unit::Nanosecond) => Ok(Precision::Digits(9)),
        }
    }
}

/// The unit name is checked right away. Category validation follows
/// the later time zone option, even for the recognized name "auto".
#[derive(Clone, Copy, Debug)]
enum Smallest {
    Unset,
    Auto,
    Unit(Unit),
}

#[derive(Clone, Copy, Debug)]
enum Field {
    Calendar,
    Digits,
    Offset,
    Mode,
    Smallest,
    Zone,
    ZoneName,
}

impl Field {
    const fn order(class: Class) -> &'static [Self] {
        match class {
            Class::PlainDate | Class::PlainMonthDay | Class::PlainYearMonth => &[Self::Calendar],
            Class::PlainTime | Class::Duration => &[Self::Digits, Self::Mode, Self::Smallest],
            Class::PlainDateTime => &[Self::Calendar, Self::Digits, Self::Mode, Self::Smallest],
            Class::Instant => &[Self::Digits, Self::Mode, Self::Smallest, Self::Zone],
            Class::ZonedDateTime => &[
                Self::Calendar,
                Self::Digits,
                Self::Offset,
                Self::Mode,
                Self::Smallest,
                Self::ZoneName,
            ],
        }
    }

    const fn request(self, object: ObjectId) -> Request {
        let (name, cast) = match self {
            Self::Calendar => ("calendarName", Cast::Text),
            Self::Digits => ("fractionalSecondDigits", Cast::Digits),
            Self::Offset => ("offset", Cast::Text),
            Self::Mode => ("roundingMode", Cast::Text),
            Self::Smallest => ("smallestUnit", Cast::Text),
            Self::Zone => ("timeZone", Cast::Raw),
            Self::ZoneName => ("timeZoneName", Cast::Text),
        };
        Request::Property(object, name, cast)
    }
}

fn render(
    receiver: Instance,
    options: Options,
    mode: RoundingMode,
    scratch: &mut [u16; MAX_UNITS],
) -> Option<&[u16]> {
    let (round, digits) = match options.precision {
        Precision::Auto => (Rounding::fraction(None, mode)?, None),
        Precision::Digits(n) => (Rounding::fraction(Some(n), mode)?, Some(n)),
        Precision::Minute => (
            Rounding {
                unit: Unit::Minute,
                mode,
                increment: 1,
            },
            None,
        ),
    };
    let slots = match receiver {
        Instance::Duration(d) => {
            return jillclimb_duration_string::format(
                round.duration_format(d)?,
                digits,
                scratch.first_chunk_mut()?,
            );
        }
        Instance::Value(v) => v.slots(),
    };
    let rounded = match slots {
        Slots::Instant(i) => Slots::Instant(round.instant(i)?),
        Slots::PlainTime(time) => Slots::PlainTime(round.time(time)?),
        Slots::PlainDateTime(dt, c) => Slots::PlainDateTime(round.date_time(dt)?, c),
        Slots::ZonedDateTime(i, z, c) => Slots::ZonedDateTime(round.instant(i)?, z, c),
        Slots::PlainDate(..) | Slots::PlainMonthDay(..) | Slots::PlainYearMonth(..) => slots,
    };
    jillclimb_temporal_format::format(rounded, options, scratch.first_chunk_mut()?)
}
