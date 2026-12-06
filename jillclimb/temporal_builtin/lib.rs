//! Temporal dispatch uses immutable intrinsic identities and private
//! receiver brands. All observable guest calls return to the VM stack.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::{BigIntHost, BigInts};
use binary::from_int64;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use duration::Unit;
use heap::{Heap, HeapHost, ObjectKind};
use intrinsic::{Builtin, InstantMethod, Key, Role, TemporalNowMethod};
use policy::{Budget, Fault, Resource};
use temporal::{Calendar, Date, Instant, NS_PER_HOUR, Slots, Zone};
use temporal_object::{Class, Context, Error, Identifier, Instance};
use value::Value;

pub use temporal_construct::Resume;

pub const fn handles(builtin: Builtin) -> bool {
    matches!(builtin, Builtin::TemporalNow(_)) || Class::of(builtin).is_some()
}

pub async fn begin<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut cx = Context {
        host,
        budget,
        heap,
        integers,
    };
    if call.new_target.is_some() && !builtin.is_constructor() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    if builtin.is_constructor()
        || matches!(
            builtin,
            Builtin::Instant(
                InstantMethod::FromEpochMilliseconds | InstantMethod::FromEpochNanoseconds
            )
        )
    {
        return match pin!(temporal_construct::begin(&mut cx, builtin, call)).await {
            Ok(step) => Ok(step),
            Err(error) => error.finish(),
        };
    }
    match pin!(direct(&mut cx, builtin, call)).await {
        Ok(value) => Ok(CallStep::Complete(BuiltinStep::Return(value))),
        Err(error) => error.finish(),
    }
}

pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    budget.charge(host, Resource::Fuel, 1)?;
    let mut cx = Context {
        host,
        budget,
        heap,
        integers,
    };
    match pin!(temporal_construct::resume(&mut cx, next, call, result)).await {
        Ok(step) => Ok(step),
        Err(error) => error.finish(),
    }
}

async fn direct<H>(
    cx: &mut Context<'_, H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<Value, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if let Builtin::TemporalNow(method) = builtin {
        return pin!(now(cx, method, call.arg(0))).await;
    }
    if builtin == Builtin::Instant(InstantMethod::ToTemporalInstant) {
        let Value::Object(id) = call.receiver else {
            return Err(ErrorKind::Type.into());
        };
        let ObjectKind::Date(ms) = cx.heap.kind(id)? else {
            return Err(ErrorKind::Type.into());
        };
        let time = date::Time::clip(ms).ok_or(ErrorKind::Range)?;
        let value = Instance::new(Slots::Instant(instant(time).ok_or(ErrorKind::Range)?))?;
        return Ok(pin!(cx.create(value, None)).await?);
    }
    let class = Class::of(builtin).ok_or(Fault::InvalidState)?;
    let def = builtin.definition();
    let Key::String(key) = def.key else {
        return Err(Fault::InvalidState.into());
    };
    if def.owner != class.prototype() {
        // TODO(anp) Handle static conversion and comparison with property bags.
        return Err(Fault::Unsupported.into());
    }
    let receiver = cx
        .instance(call.receiver)?
        .filter(|v| v.class() == class)
        .ok_or(ErrorKind::Type)?;
    if def.role == Role::Getter {
        return pin!(get(cx, receiver, key)).await;
    }
    if key == "valueOf" {
        return Err(ErrorKind::Type.into());
    }
    if let Instance::Duration(d) = receiver {
        let duration = match key {
            "abs" => {
                if d.sign() < 0 {
                    d.negated()
                } else {
                    d
                }
            }
            "negated" => d.negated(),
            _ => return Err(Fault::Unsupported.into()),
        };
        return Ok(pin!(cx.create(Instance::Duration(duration), None)).await?);
    }
    // TODO(anp) Route the remaining prototype operations as they are implemented.
    Err(Fault::Unsupported.into())
}

fn instant(time: date::Time) -> Option<Instant> {
    Instant::new(i128::from(time.as_millis()).checked_mul(1_000_000)?)
}

async fn now<H>(
    cx: &mut Context<'_, H>,
    method: TemporalNowMethod,
    arg: Value,
) -> Result<Value, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if method == TemporalNowMethod::TimeZoneId {
        return Ok(pin!(cx.name("UTC")).await?);
    }
    let zone = if method == TemporalNowMethod::Instant || matches!(arg, Value::Undefined) {
        Zone::UTC
    } else {
        cx.zone(arg, Identifier::Like)?
    };
    let now = pin!(date_builtin::now(cx.host, cx.budget)).await?;
    let instant = instant(now).ok_or(Fault::InvalidState)?;
    let local = zone.local(instant).ok_or(Fault::InvalidState)?;
    let slots = match method {
        TemporalNowMethod::Instant => Slots::Instant(instant),
        TemporalNowMethod::ZonedDateTimeIso => Slots::ZonedDateTime(instant, zone, Calendar::Iso),
        TemporalNowMethod::PlainDateTimeIso => Slots::PlainDateTime(local, Calendar::Iso),
        TemporalNowMethod::PlainDateIso => Slots::PlainDate(local.date, Calendar::Iso),
        TemporalNowMethod::PlainTimeIso => Slots::PlainTime(local.time),
        TemporalNowMethod::TimeZoneId => return Err(Fault::InvalidState.into()),
    };
    Ok(pin!(cx.create(Instance::new(slots)?, None)).await?)
}

async fn get<H>(
    cx: &mut Context<'_, H>,
    receiver: Instance,
    key: &'static str,
) -> Result<Value, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let slots = match receiver {
        Instance::Duration(duration) => {
            if key == "sign" {
                return Ok(Value::Number(f64::from(duration.sign())));
            }
            if key == "blank" {
                return Ok(Value::Boolean(duration.sign() == 0));
            }
            let unit = Unit::ALL
                .into_iter()
                .find(|unit| unit.plural() == key)
                .ok_or(Fault::InvalidState)?;
            return Ok(Value::Number(duration.field(unit)));
        }
        Instance::Value(value) => value.slots(),
    };
    if let Slots::Instant(instant) | Slots::ZonedDateTime(instant, ..) = slots {
        if key == "epochNanoseconds" {
            let id = pin!(
                cx.integers
                    .intern_i128(cx.host, cx.budget, instant.nanoseconds())
            )
            .await?;
            return Ok(Value::BigInt(id));
        }
        if key == "epochMilliseconds" {
            return Ok(Value::Number(from_int64(instant.milliseconds())));
        }
    }
    let (date, time) = match slots {
        Slots::Instant(_) => return Err(Fault::InvalidState.into()),
        Slots::PlainDate(date, _)
        | Slots::PlainYearMonth(date, _)
        | Slots::PlainMonthDay(date, _) => (Some(date), None),
        Slots::PlainDateTime(dt, _) => (Some(dt.date), Some(dt.time)),
        Slots::PlainTime(time) => (None, Some(time)),
        Slots::ZonedDateTime(instant, zone, _) => {
            let dt = zone.local(instant).ok_or(Fault::InvalidState)?;
            if key == "timeZoneId"
                && let Some(name) = zone.name()
            {
                return Ok(pin!(cx.name(name)).await?);
            }
            if key == "offsetNanoseconds" {
                return Ok(Value::Number(from_int64(zone.offset_at(instant))));
            }
            if key == "hoursInDay" {
                let tomorrow = Date::from_epoch_days(
                    dt.date
                        .epoch_days()
                        .checked_add(1)
                        .ok_or(ErrorKind::Range)?,
                );
                let first = zone.start_of_day(dt.date).ok_or(ErrorKind::Range)?;
                let last = zone.start_of_day(tomorrow).ok_or(ErrorKind::Range)?;
                let day = last
                    .nanoseconds()
                    .checked_sub(first.nanoseconds())
                    .ok_or(Fault::Overflow)?;
                let day = i64::try_from(day).map_err(|_| Fault::Overflow)?;
                return Ok(Value::Number(from_int64(day) / from_int64(NS_PER_HOUR)));
            }
            if matches!(key, "timeZoneId" | "offset") {
                // TODO(anp) Use the Temporal offset string formatter.
                return Err(Fault::Unsupported.into());
            }
            (Some(dt.date), Some(dt.time))
        }
    };
    if let Some(time) = time {
        let [hour, minute, second, milli, micro, nano] = time.fields();
        let value = match key {
            "hour" => Some(hour),
            "minute" => Some(minute),
            "second" => Some(second),
            "millisecond" => Some(milli),
            "microsecond" => Some(micro),
            "nanosecond" => Some(nano),
            _ => None,
        };
        if let Some(n) = value {
            return Ok(Value::Number(f64::from(n)));
        }
    }
    let date = date.ok_or(Fault::InvalidState)?;
    let c = slots.calendar().ok_or(Fault::InvalidState)?;
    let fields = date.fields();
    let year = fields.year;
    let n = match key {
        "calendarId" => return Ok(pin!(cx.name(c.name())).await?),
        "era" | "eraYear" if c == Calendar::Iso => return Ok(Value::Undefined),
        "era" => return Ok(pin!(cx.name(if year > 0 { "ce" } else { "bce" })).await?),
        "eraYear" => {
            return Ok(Value::Number(f64::from(if year > 0 {
                year
            } else {
                1i32.checked_sub(year).ok_or(Fault::Overflow)?
            })));
        }
        "year" => return Ok(Value::Number(f64::from(year))),
        "month" => fields.month,
        "monthCode" => {
            let m = u16::try_from(fields.month).map_err(|_| Fault::InvalidState)?;
            let text = [
                77,
                48u16.saturating_add(m.div_euclid(10)),
                48u16.saturating_add(m.rem_euclid(10)),
            ];
            return Ok(pin!(cx.text(&text)).await?);
        }
        "day" => fields.day,
        "dayOfWeek" => fields.day_of_week,
        "dayOfYear" => fields.day_of_year,
        "weekOfYear" | "yearOfWeek" if c != Calendar::Iso => return Ok(Value::Undefined),
        "weekOfYear" => date.iso_week().1,
        "yearOfWeek" => return Ok(Value::Number(f64::from(date.iso_week().0))),
        "daysInWeek" => 7,
        "daysInMonth" => gregorian::days_in_month(year, fields.month).ok_or(Fault::InvalidState)?,
        "daysInYear" => gregorian::days_in_year(year),
        "monthsInYear" => 12,
        "inLeapYear" => return Ok(Value::Boolean(gregorian::is_leap_year(year))),
        _ => return Err(Fault::InvalidState.into()),
    };
    Ok(Value::Number(f64::from(n)))
}
