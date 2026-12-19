//! Temporal operations on resolved slots. These functions do not invoke
//! guest code or allocate a result.

#![no_std]

use jillclimb_bigint_store::BigIntHost;
use jillclimb_call::ErrorKind;
use jillclimb_duration::Duration;
use jillclimb_heap::HeapHost;
use jillclimb_policy::Fault;
use jillclimb_temporal::{Calendar, DateTime, Offset, Overflow, Slots, Time, Zone};
use jillclimb_temporal_object::{Context, Error, Identifier, Instance};
use jillclimb_value::Value;

/// Calendar and zone identities do not affect ordering. Split days and
/// nanoseconds keep the suspended method aligned to a machine word.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
// Leave room for the comparison phase beside this twelve-byte value.
#[repr(Rust, packed(4))]
pub struct Position {
    day: i32,
    ns: i64,
}

impl Position {
    pub const fn new(instance: Instance) -> Option<Self> {
        let Instance::Value(t) = instance else {
            return None;
        };
        let dt = match t.slots() {
            Slots::Instant(i) | Slots::ZonedDateTime(i, ..) => i.utc(),
            Slots::PlainDateTime(dt, _) => dt,
            Slots::PlainTime(t) => {
                return Some(Self {
                    day: 0,
                    ns: t.nanoseconds(),
                });
            }
            Slots::PlainDate(d, _) | Slots::PlainYearMonth(d, _) => {
                return Some(Self {
                    day: d.epoch_days(),
                    ns: 0,
                });
            }
            Slots::PlainMonthDay(..) => return None,
        };
        Some(Self {
            day: dt.date.epoch_days(),
            ns: dt.time.nanoseconds(),
        })
    }
}

pub fn convert<H>(
    cx: &mut Context<'_, H>,
    receiver: Instance,
    key: &str,
    arg: Value,
) -> Result<Instance, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let slots = match receiver {
        Instance::Duration(d) => {
            let duration = match key {
                "abs" if d.sign() >= 0 => d,
                "abs" | "negated" => d.negated(),
                _ => return Err(Fault::Unsupported.into()),
            };
            return Ok(Instance::Duration(duration));
        }
        Instance::Value(t) => t.slots(),
    };
    let result = match (key, slots) {
        ("toZonedDateTimeISO", Slots::Instant(i)) => {
            Slots::ZonedDateTime(i, cx.zone(arg, Identifier::Like)?, Calendar::Iso)
        }
        ("withTimeZone", Slots::ZonedDateTime(i, _, c)) => {
            Slots::ZonedDateTime(i, cx.zone(arg, Identifier::Like)?, c)
        }
        ("toInstant", Slots::ZonedDateTime(i, ..)) => Slots::Instant(i),
        ("withCalendar", Slots::ZonedDateTime(i, z, _)) => {
            Slots::ZonedDateTime(i, z, cx.calendar(arg, Identifier::Like)?)
        }
        ("withCalendar", Slots::PlainDate(date, _)) => {
            Slots::PlainDate(date, cx.calendar(arg, Identifier::Like)?)
        }
        ("withCalendar", Slots::PlainDateTime(dt, _)) => {
            Slots::PlainDateTime(dt, cx.calendar(arg, Identifier::Like)?)
        }
        ("toPlainYearMonth", Slots::PlainDate(date, c)) => {
            Slots::PlainYearMonth(c.year_month(date).ok_or(ErrorKind::Range)?, c)
        }
        ("toPlainMonthDay", Slots::PlainDate(date, c)) => {
            let f = c.fields(date);
            let date = c
                .month_day(f.month_code, f.day, Overflow::Constrain)
                .ok_or(ErrorKind::Range)?;
            Slots::PlainMonthDay(date, c)
        }
        ("toPlainDate", Slots::PlainDateTime(dt, c)) => Slots::PlainDate(dt.date, c),
        ("toPlainTime", Slots::PlainDateTime(dt, _)) => Slots::PlainTime(dt.time),
        ("toPlainDate", Slots::ZonedDateTime(i, z, c)) => {
            Slots::PlainDate(z.local(i).ok_or(Fault::InvalidState)?.date, c)
        }
        ("toPlainTime", Slots::ZonedDateTime(i, z, _)) => {
            Slots::PlainTime(z.local(i).ok_or(Fault::InvalidState)?.time)
        }
        ("toPlainDateTime", Slots::ZonedDateTime(i, z, c)) => {
            Slots::PlainDateTime(z.local(i).ok_or(Fault::InvalidState)?, c)
        }
        ("startOfDay", Slots::ZonedDateTime(i, z, c)) => {
            let date = z.local(i).ok_or(Fault::InvalidState)?.date;
            Slots::ZonedDateTime(z.start_of_day(date).ok_or(ErrorKind::Range)?, z, c)
        }
        // TODO(anp) Route locale-sensitive formatting through Intl.
        _ => return Err(Fault::Unsupported.into()),
    };
    Ok(Instance::new(result)?)
}

pub fn transition<H>(
    cx: &Context<'_, H>,
    receiver: Value,
    value: Value,
) -> Result<Option<Instance>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let Some(Instance::Value(t)) = cx.instance(receiver)? else {
        return Err(Fault::InvalidState.into());
    };
    let Slots::ZonedDateTime(instant, zone, c) = t.slots() else {
        return Err(Fault::InvalidState.into());
    };
    let next = cx.keyword(value, &[("next", true), ("previous", false)])?;
    let when = if next {
        zone.next_transition(instant)
    } else {
        zone.previous_transition(instant)
    };
    if let Some(i) = when {
        return Ok(Some(Instance::new(Slots::ZonedDateTime(i, zone, c))?));
    }
    Ok(None)
}

pub fn to_zoned<H>(
    cx: &Context<'_, H>,
    receiver: Value,
    zone: Zone,
    option: Value,
) -> Result<Instance, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let Some(Instance::Value(t)) = cx.instance(receiver)? else {
        return Err(Fault::InvalidState.into());
    };
    let Slots::PlainDateTime(dt, c) = t.slots() else {
        return Err(Fault::InvalidState.into());
    };
    let when = zone
        .resolve(dt, cx.disambiguation(option)?, Offset::Wall)
        .ok_or(ErrorKind::Range)?;
    Ok(Instance::new(Slots::ZonedDateTime(when, zone, c))?)
}

pub fn equal(a: Instance, b: Instance) -> bool {
    if let (Instance::Value(a), Instance::Value(b)) = (a, b)
        && let (Slots::ZonedDateTime(x, z, c), Slots::ZonedDateTime(y, w, d)) =
            (a.slots(), b.slots())
    {
        return x == y && c == d && z.equivalent(w);
    }
    a == b
}

pub fn with_time<H>(
    cx: &Context<'_, H>,
    receiver: Value,
    zone: Option<Zone>,
    time: Option<Time>,
) -> Result<Instance, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let Some(Instance::Value(t)) = cx.instance(receiver)? else {
        return Err(Fault::InvalidState.into());
    };
    let (date, c, zone) = match t.slots() {
        Slots::PlainDate(date, c) => (date, c, zone),
        Slots::PlainDateTime(dt, c) => (dt.date, c, None),
        Slots::ZonedDateTime(i, z, c) => (z.local(i).ok_or(Fault::InvalidState)?.date, c, Some(z)),
        Slots::Instant(_)
        | Slots::PlainYearMonth(..)
        | Slots::PlainMonthDay(..)
        | Slots::PlainTime(_) => return Err(Fault::InvalidState.into()),
    };
    let dt = DateTime {
        date,
        time: time.unwrap_or(Time::MIDNIGHT),
    };
    let slots = if let Some(zone) = zone {
        let instant = if time.is_some() {
            zone.instant(dt)
        } else {
            zone.start_of_day(date)
        }
        .ok_or(ErrorKind::Range)?;
        Slots::ZonedDateTime(instant, zone, c)
    } else {
        Slots::PlainDateTime(dt, c)
    };
    Ok(Instance::new(slots)?)
}

/// Operands and any overflow policy are already resolved.
pub fn add(
    receiver: Instance,
    duration: Duration,
    overflow: Overflow,
) -> Result<Instance, ErrorKind> {
    match receiver {
        Instance::Duration(first) => {
            let result =
                jillclimb_temporal_math::add_duration(first, duration).ok_or(ErrorKind::Range)?;
            Ok(Instance::Duration(result))
        }
        Instance::Value(start) => {
            let result = jillclimb_temporal_relative::add(start.slots(), duration, overflow)
                .ok_or(ErrorKind::Range)?;
            Instance::new(result)
        }
    }
}
