//! Temporal prototype operations. All observable reads use the same
//! iterative dispatcher before a result is published to the guest heap.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use bigint_store::BigIntHost;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::HeapHost;
use intrinsic::{Builtin, Key};
use policy::Fault;
use temporal::{Calendar, DateTime, Offset, Overflow, Slots, Time, Zone};
use temporal_object::{Class, Context, Error, Identifier, Instance, options};
use temporal_read::{Cast, Request};
use value::Value;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    state: State,
    reader: temporal_read::Resume,
}

#[derive(Clone, Copy, Debug)]
enum State {
    Start(Class, &'static str),
    Display(temporal_display::State),
    Transition,
    ToZoned(Zone),
}

impl State {
    fn step<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        call: Call<'_>,
        input: Option<Value>,
    ) -> Result<Step, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        match *self {
            Self::Start(class, key) => self.start(cx, call, class, key),
            Self::Display(mut plan) => {
                plan.accept(cx, input.ok_or(Fault::InvalidState)?)?;
                Ok(self.display(plan))
            }
            Self::Transition => transition(cx, call.receiver, input.ok_or(Fault::InvalidState)?),
            Self::ToZoned(zone) => {
                to_zoned(cx, call.receiver, zone, input.ok_or(Fault::InvalidState)?)
            }
        }
    }

    fn display(&mut self, plan: temporal_display::State) -> Step {
        if let Some(request) = plan.next() {
            *self = Self::Display(plan);
            Step::Read(request)
        } else {
            Step::Display(plan)
        }
    }

    fn start<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        call: Call<'_>,
        class: Class,
        key: &'static str,
    ) -> Result<Step, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let arg = call.arg(0);
        if matches!(key, "toString" | "toJSON") {
            let opts = if key == "toJSON" {
                Value::Undefined
            } else {
                arg
            };
            return Ok(self.display(temporal_display::State::new(class, opts)?));
        }
        if key == "getTimeZoneTransition" {
            return match arg {
                Value::Object(id) => {
                    *self = Self::Transition;
                    Ok(Step::Read(Request::Property(id, "direction", Cast::Text)))
                }
                Value::String(_) => transition(cx, call.receiver, arg),
                Value::Null
                | Value::Boolean(_)
                | Value::Number(_)
                | Value::Undefined
                | Value::Symbol(_)
                | Value::BigInt(_) => Err(ErrorKind::Type.into()),
            };
        }
        if key == "toZonedDateTime" && class == Class::PlainDateTime {
            let zone = cx.zone(arg, Identifier::Like)?;
            if let Some(id) = options(call.arg(1))? {
                *self = Self::ToZoned(zone);
                return Ok(Step::Read(Request::Property(
                    id,
                    "disambiguation",
                    Cast::Text,
                )));
            }
            return to_zoned(cx, call.receiver, zone, Value::Undefined);
        }
        if matches!(key, "from" | "compare") {
            // TODO(anp) Read Temporal operands and options in order.
            return Err(Fault::Unsupported.into());
        }
        let receiver = cx.instance(call.receiver)?.ok_or(Fault::InvalidState)?;
        if key == "valueOf" {
            return Err(ErrorKind::Type.into());
        }
        match receiver {
            Instance::Duration(d) => {
                let duration = match key {
                    "abs" if d.sign() >= 0 => d,
                    "abs" | "negated" => d.negated(),
                    _ => return Err(Fault::Unsupported.into()),
                };
                Ok(Step::Create(Instance::Duration(duration)))
            }
            Instance::Value(value) => direct(cx, value.slots(), key, arg),
        }
    }
}

enum Step {
    Read(Request),
    Create(Instance),
    Display(temporal_display::State),
    Return(Value),
}

impl Step {
    fn new(slots: Slots) -> Result<Self, ErrorKind> {
        Ok(Self::Create(Instance::new(slots)?))
    }
}

pub async fn begin<H>(
    cx: &mut Context<'_, H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let class = Class::of(builtin).ok_or(Fault::InvalidState)?;
    let def = builtin.definition();
    let Key::String(key) = def.key else {
        return Err(Fault::InvalidState.into());
    };
    if def.owner == class.prototype()
        && cx
            .instance(call.receiver)?
            .is_none_or(|v| v.class() != class)
    {
        return Err(ErrorKind::Type.into());
    }
    pin!(advance(cx, State::Start(class, key), call, None)).await
}

pub async fn resume<H>(
    cx: &mut Context<'_, H>,
    next: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let step = pin!(temporal_read::resume(cx, next.reader, result)).await?;
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|reader| Resume { reader, ..next }));
    };
    pin!(advance(cx, next.state, call, Some(value))).await
}

async fn advance<H>(
    cx: &mut Context<'_, H>,
    mut state: State,
    call: Call<'_>,
    mut input: Option<Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let result = loop {
        match state.step(cx, call, input.take())? {
            Step::Read(request) => {
                let step = pin!(temporal_read::begin(cx, request)).await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(step.map_resume(|reader| Resume { state, reader }));
                };
                input = Some(value);
            }
            Step::Create(instance) => break pin!(cx.create(instance, None)).await?,
            Step::Display(plan) => {
                let receiver = cx.instance(call.receiver)?.ok_or(Fault::InvalidState)?;
                break pin!(plan.finish(cx, receiver)).await?;
            }
            Step::Return(value) => break value,
        }
    };
    Ok(CallStep::Complete(BuiltinStep::Return(result)))
}

fn direct<H>(
    cx: &mut Context<'_, H>,
    slots: Slots,
    key: &'static str,
    arg: Value,
) -> Result<Step, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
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
        ("toPlainDateTime", Slots::PlainDate(date, c)) if matches!(arg, Value::Undefined) => {
            Slots::PlainDateTime(
                DateTime {
                    date,
                    time: Time::MIDNIGHT,
                },
                c,
            )
        }
        // TODO(anp) Support property bags and remaining prototype operations.
        _ => return Err(Fault::Unsupported.into()),
    };
    Ok(Step::new(result)?)
}

fn transition<H>(
    cx: &Context<'_, H>,
    receiver: Value,
    value: Value,
) -> Result<Step, Error<H::Error>>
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
        return Ok(Step::new(Slots::ZonedDateTime(i, zone, c))?);
    }
    Ok(Step::Return(Value::Null))
}

fn to_zoned<H>(
    cx: &Context<'_, H>,
    receiver: Value,
    zone: Zone,
    option: Value,
) -> Result<Step, Error<H::Error>>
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
    Ok(Step::new(Slots::ZonedDateTime(when, zone, c))?)
}
