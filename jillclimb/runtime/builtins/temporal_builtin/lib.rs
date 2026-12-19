//! Temporal dispatch uses immutable intrinsic identities and private
//! receiver brands. All observable guest calls return to the VM stack.

#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::{BigIntHost, BigInts, PendingIntegers};
use jillclimb_binary::from_int64;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_clock::ClockHost;
use jillclimb_duration::Unit;
use jillclimb_heap::{Heap, HeapHost, ObjectKind};
use jillclimb_intrinsic::{Builtin, InstantMethod, Key, Role, TemporalNowMethod};
use jillclimb_policy::{Budget, Fault, Host};
use jillclimb_temporal::{Calendar, Date, Instant, NS_PER_HOUR, Slots, Zone};
use jillclimb_temporal_object::{Class, Context, Error, Identifier, Instance};
use jillclimb_value::Value;

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingIntegers<Next>);

impl Resume {
    fn bind<H, R>(
        cx: &mut Context<'_, H>,
        result: Result<CallStep<R>, Error<H::Error>>,
        next: impl FnOnce(R) -> Next,
    ) -> Result<CallStep<Self>, Fault<H::Error>>
    where
        H: HeapHost + BigIntHost,
        R: Copy,
    {
        let step = match result {
            Ok(step) => step,
            Err(error) => return error.finish(),
        };
        step.try_map_resume(|state| cx.integers.suspend(next(state)).map(Self))
    }
}

#[derive(Clone, Copy, Debug)]
enum Next {
    Construct(jillclimb_temporal_construct::Resume),
    Method(jillclimb_temporal_method::Resume),
    DurationFormat(jillclimb_duration_format_builtin::Resume),
}

pub const fn handles(builtin: Builtin) -> bool {
    if Class::date_locale(builtin).is_some() {
        return false;
    }
    matches!(builtin, Builtin::TemporalNow(_))
        || Class::of(builtin).is_some()
        || jillclimb_duration_format_builtin::handles(builtin)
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
    H: HeapHost + BigIntHost + ClockHost<<H as Host>::Error>,
{
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.charge_fuel(host, 1).await?;
    let mut cx = Context {
        host,
        budget,
        heap,
        integers,
    };
    if call.new_target.is_some() && !builtin.is_constructor() {
        return Ok(CallStep::Complete(BuiltinStep::Error(ErrorKind::Type)));
    }
    if jillclimb_duration_format_builtin::handles(builtin) {
        let result = pin!(jillclimb_duration_format_builtin::begin(
            &mut cx, builtin, call
        ))
        .await;
        return Resume::bind(&mut cx, result, Next::DurationFormat);
    }
    if builtin.is_constructor()
        || matches!(
            builtin,
            Builtin::Instant(
                InstantMethod::FromEpochMilliseconds | InstantMethod::FromEpochNanoseconds
            )
        )
    {
        let result = pin!(jillclimb_temporal_construct::begin(&mut cx, builtin, call)).await;
        return Resume::bind(&mut cx, result, Next::Construct);
    }
    if !matches!(
        builtin,
        Builtin::TemporalNow(_) | Builtin::Instant(InstantMethod::ToTemporalInstant)
    ) && builtin.definition().role != Role::Getter
    {
        let result = pin!(jillclimb_temporal_method::begin(&mut cx, builtin, call)).await;
        return Resume::bind(&mut cx, result, Next::Method);
    }
    match pin!(direct(&mut cx, builtin, call)).await {
        Ok(value) => Ok(CallStep::Complete(BuiltinStep::Return(value))),
        Err(error) => error.finish(),
    }
}

/// Only a multi-field constructor can read further positional arguments
/// from the VM frame. Conversions cannot redirect the receiver or new target.
pub async fn resume<H>(
    host: &H,
    budget: &mut Budget,
    heap: &mut Heap<H>,
    integers: &mut BigInts<H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    // A method or formatter callback can also throw a BigInt. Its local
    // index may name a different integer even under the original payer.
    let next = next.0.enter(integers)?;
    match next {
        Next::Construct(read) => read.check_heap(heap)?,
        Next::DurationFormat(read) => read.check_heap(heap)?,
        Next::Method(read) => read.check_heap(heap)?,
    }
    heap.check_payer(budget)?;
    integers.check_account(budget)?;
    budget.charge_fuel(host, 1).await?;
    let mut cx = Context {
        host,
        budget,
        heap,
        integers,
    };
    match next {
        Next::DurationFormat(next) => {
            let result = pin!(jillclimb_duration_format_builtin::resume(
                &mut cx, next, result
            ))
            .await;
            Resume::bind(&mut cx, result, Next::DurationFormat)
        }
        Next::Construct(next) => {
            let result = pin!(jillclimb_temporal_construct::resume(&mut cx, next, result)).await;
            Resume::bind(&mut cx, result, Next::Construct)
        }
        Next::Method(next) => {
            let result = pin!(jillclimb_temporal_method::resume(&mut cx, next, result)).await;
            Resume::bind(&mut cx, result, Next::Method)
        }
    }
}

async fn direct<H>(
    cx: &mut Context<'_, H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<Value, Error<H::Error>>
where
    H: HeapHost + BigIntHost + ClockHost<<H as Host>::Error>,
{
    if let Builtin::TemporalNow(method) = builtin {
        return pin!(now(cx, method, call.arg(0))).await;
    }
    if builtin == Builtin::Instant(InstantMethod::ToTemporalInstant) {
        let Value::Object(id) = call.receiver else {
            return Err(ErrorKind::Type.into());
        };
        let ObjectKind::Date(date) = cx.heap.kind(id)? else {
            return Err(ErrorKind::Type.into());
        };
        let time = date.time().ok_or(ErrorKind::Range)?;
        let value = Instance::new(Slots::Instant(Instant::from(time)))?;
        return Ok(pin!(cx.create(value, None)).await?);
    }
    let class = Class::of(builtin).ok_or(Fault::InvalidState)?;
    let def = builtin.definition();
    let Key::String(key) = def.key else {
        return Err(Fault::InvalidState.into());
    };
    let receiver = cx
        .instance(call.receiver)?
        .filter(|v| v.class() == class)
        .ok_or(ErrorKind::Type)?;
    pin!(get(cx, receiver, key)).await
}

async fn now<H>(
    cx: &mut Context<'_, H>,
    method: TemporalNowMethod,
    arg: Value,
) -> Result<Value, Error<H::Error>>
where
    H: HeapHost + BigIntHost + ClockHost<<H as Host>::Error>,
{
    if method == TemporalNowMethod::TimeZoneId {
        return Ok(pin!(cx.name("UTC")).await?);
    }
    let zone = if method == TemporalNowMethod::Instant || matches!(arg, Value::Undefined) {
        Zone::UTC
    } else {
        cx.zone(arg, Identifier::Like)?
    };
    let now = pin!(jillclimb_clock::now(cx.host, cx.budget)).await?;
    let instant = Instant::from(now);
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
                return Ok(Value::Number(from_int64(
                    zone.offset_at(instant)
                        .ok_or(Fault::InvalidState)?
                        .nanoseconds(),
                )));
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
                let offset = jillclimb_temporal_format::Offset::new(
                    zone.offset_at(instant).ok_or(Fault::InvalidState)?,
                )
                .ok_or(Fault::InvalidState)?;
                return Ok(pin!(cx.label(offset)).await?);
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
    let fields = c.fields(date);
    let n = match key {
        "calendarId" => return Ok(pin!(cx.name(c.name())).await?),
        "era" => {
            if let Some(era) = fields.era {
                return Ok(pin!(cx.name(era)).await?);
            }
            return Ok(Value::Undefined);
        }
        "eraYear" => {
            return Ok(fields
                .era_year
                .map_or(Value::Undefined, |y| Value::Number(f64::from(y))));
        }
        "year" => return Ok(Value::Number(f64::from(fields.year))),
        "month" => fields.month,
        "monthCode" => return Ok(pin!(cx.label(fields.month_code)).await?),
        "day" => fields.day,
        "dayOfWeek" => fields.day_of_week,
        "dayOfYear" => fields.day_of_year,
        "weekOfYear" | "yearOfWeek" => {
            let Some((year, week)) = fields.week else {
                return Ok(Value::Undefined);
            };
            return Ok(Value::Number(if key == "yearOfWeek" {
                f64::from(year)
            } else {
                f64::from(week)
            }));
        }
        "daysInWeek" => 7,
        "daysInMonth" => fields.days_in_month,
        "daysInYear" => fields.days_in_year,
        "monthsInYear" => fields.months_in_year,
        "inLeapYear" => return Ok(Value::Boolean(fields.in_leap_year)),
        _ => return Err(Fault::InvalidState.into()),
    };
    Ok(Value::Number(f64::from(n)))
}
