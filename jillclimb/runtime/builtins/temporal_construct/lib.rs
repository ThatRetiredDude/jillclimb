//! Temporal constructors and epoch conversions. Coercions and prototype
//! lookup yield to the VM before advancing to the next observable step.

#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_duration::Duration;
use jillclimb_heap::HeapHost;
use jillclimb_intrinsic::{Builtin, InstantMethod};
use jillclimb_policy::{Fault, Resource};
use jillclimb_primitive::Hint;
use jillclimb_temporal::{Calendar, Date, DateTime, Instant, Slots, Temporal, Time};
use jillclimb_temporal_object::{Class, Context, Error, Identifier, Instance, Integer};
use jillclimb_value::{ObjectId, Value};

/// A partial list of constructor inputs, or a finished value awaiting its
/// derived prototype. The original call remains on the guest frame stack.
#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

#[derive(Clone, Copy, Debug)]
enum After {
    Number(Input, jillclimb_primitive::Resume),
    Prototype(Temporal),
    // The derived i128 total would increase the alignment of every VM
    // frame. Reconstruct it from the validated fields after the callback.
    DurationPrototype([f64; 10]),
}

#[derive(Clone, Copy, Debug)]
struct Input {
    fields: [f64; 10],
    next: usize,
    class: Class,
    calendar: Calendar,
    millis: bool,
}

impl Input {
    const fn field(self) -> Field {
        match (self.class, self.next) {
            (Class::Instant | Class::ZonedDateTime, 0) => Field::Epoch,
            (Class::PlainDate | Class::PlainDateTime, 0..3)
            | (Class::PlainYearMonth | Class::PlainMonthDay, 0..2) => Field::Required,
            (Class::PlainDate, 3)
            | (Class::PlainDateTime, 9)
            | (Class::PlainYearMonth | Class::PlainMonthDay, 2) => Field::Calendar,
            (Class::PlainTime, 0..6) | (Class::PlainDateTime, 3..9) | (Class::Duration, 0..10) => {
                Field::Optional(0.0)
            }
            (Class::PlainYearMonth, 3) => Field::Optional(1.0),
            (Class::PlainMonthDay, 3) => Field::Optional(1972.0),
            _ => Field::Done,
        }
    }

    fn finish(self) -> Option<Instance> {
        let [first, second, third, fourth, ..] = self.fields;
        let slots = match self.class {
            Class::Duration => return Duration::new(self.fields).map(Instance::Duration),
            Class::Instant | Class::ZonedDateTime => return None,
            Class::PlainTime => Slots::PlainTime(self.time(0)?),
            Class::PlainMonthDay => {
                Slots::PlainMonthDay(date(fourth, first, second)?, self.calendar)
            }
            Class::PlainYearMonth => {
                Slots::PlainYearMonth(date(first, second, fourth)?, self.calendar)
            }
            Class::PlainDate => Slots::PlainDate(date(first, second, third)?, self.calendar),
            Class::PlainDateTime => Slots::PlainDateTime(
                DateTime {
                    date: date(first, second, third)?,
                    time: self.time(3)?,
                },
                self.calendar,
            ),
        };
        Instance::new(slots).ok()
    }

    fn time(self, start: usize) -> Option<Time> {
        let mut fields = [0; 6];
        let (numbers, _) = self.fields.get(start..)?.split_first_chunk::<6>()?;
        for (out, &number) in fields.iter_mut().zip(numbers) {
            *out = unsigned(number)?;
        }
        Time::new(fields)
    }

    fn epoch<H>(
        self,
        cx: &mut Context<'_, H>,
        value: Value,
        call: Call<'_>,
    ) -> Result<Instance, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let ns = if self.millis {
            let ms = cx.integer(value, Integer::Exact)?;
            if ms.abs() > 8_640_000_000_000_000.0 {
                return Err(ErrorKind::Range.into());
            }
            i128::from(jillclimb_binary::to_int64(ms))
                .checked_mul(1_000_000)
                .ok_or(Fault::Overflow)?
        } else {
            jillclimb_bigint_builtin::to_i128(cx.host, cx.budget, cx.heap, cx.integers, value)??
        };
        let instant = Instant::new(ns).ok_or(ErrorKind::Range)?;
        let slots = if self.class == Class::ZonedDateTime {
            let zone = cx.zone(call.arg(1), Identifier::Bare)?;
            let calendar = calendar(cx, call.arg(2))?;
            Slots::ZonedDateTime(instant, zone, calendar)
        } else {
            Slots::Instant(instant)
        };
        Ok(Instance::new(slots)?)
    }
}

enum Field {
    Required,
    Optional(f64),
    Calendar,
    Epoch,
    Done,
}

pub async fn begin<H>(
    cx: &mut Context<'_, H>,
    builtin: Builtin,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if builtin.is_constructor() != call.new_target.is_some() {
        return Err(ErrorKind::Type.into());
    }
    let input = Input {
        fields: [0.0; 10],
        next: 0,
        calendar: Calendar::Iso,
        class: Class::of(builtin).ok_or(Fault::InvalidState)?,
        millis: builtin == Builtin::Instant(InstantMethod::FromEpochMilliseconds),
    };
    pin!(advance(cx, input, call, None)).await
}

pub async fn resume<H>(
    cx: &mut Context<'_, H>,
    resume: Resume,
    call: Call<'_>,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    let instance = match resume.0 {
        After::Number(input, next) => {
            let step = pin!(jillclimb_primitive::resume(
                cx.host,
                cx.budget,
                cx.heap,
                next,
                Ok(value)
            ))
            .await?;
            if let CallStep::Complete(BuiltinStep::Return(v)) = step {
                return pin!(advance(cx, input, call, Some(v))).await;
            }
            return Ok(step.map_resume(|next| Resume(After::Number(input, next))));
        }
        After::Prototype(t) => Instance::Value(t),
        After::DurationPrototype(fields) => {
            Instance::Duration(Duration::new(fields).ok_or(Fault::InvalidState)?)
        }
    };
    let target = call.new_target.ok_or(Fault::InvalidState)?;
    let prototype = jillclimb_constructor_prototype::finish(
        cx.host,
        cx.budget,
        cx.heap,
        target,
        value,
        instance.class().prototype(),
    )?
    .ok_or(ErrorKind::Type)?;
    pin!(create(cx, instance, Some(prototype))).await
}

async fn advance<H>(
    cx: &mut Context<'_, H>,
    mut input: Input,
    call: Call<'_>,
    mut primitive: Option<Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let instance = loop {
        cx.budget.charge(cx.host, Resource::Fuel, 1)?;
        let field = input.field();
        let arg = call.arg(input.next);
        match field {
            Field::Done => break input.finish().ok_or(ErrorKind::Range)?,
            Field::Calendar => input.calendar = calendar(cx, arg)?,
            Field::Optional(_) | Field::Required | Field::Epoch => {
                let value = if let Some(v) = primitive.take() {
                    v
                } else if let Field::Optional(default) = field
                    && matches!(arg, Value::Undefined)
                {
                    Value::Number(default)
                } else if matches!(arg, Value::Object(_)) {
                    let step = pin!(jillclimb_primitive::begin(
                        cx.host,
                        cx.budget,
                        cx.heap,
                        arg,
                        Hint::Number
                    ))
                    .await?;
                    if let CallStep::Complete(BuiltinStep::Return(v)) = step {
                        v
                    } else {
                        return Ok(step.map_resume(|next| Resume(After::Number(input, next))));
                    }
                } else {
                    arg
                };
                if matches!(field, Field::Epoch) {
                    break input.epoch(cx, value, call)?;
                }
                let conversion = if input.class == Class::Duration {
                    Integer::Exact
                } else {
                    Integer::Truncated
                };
                *input
                    .fields
                    .get_mut(input.next)
                    .ok_or(Fault::InvalidState)? = cx.integer(value, conversion)?;
            }
        }
        input.next = input.next.checked_add(1).ok_or(Fault::Overflow)?;
    };
    let prototype = if let Some(target) = call.new_target {
        let step = pin!(jillclimb_constructor_prototype::begin(
            cx.host,
            cx.budget,
            cx.heap,
            target,
            instance.class().prototype(),
        ))
        .await?;
        match step {
            jillclimb_constructor_prototype::Step::Ready(id) => Some(id),
            jillclimb_constructor_prototype::Step::Invoke(step) => {
                let next = match instance {
                    Instance::Value(t) => After::Prototype(t),
                    Instance::Duration(d) => After::DurationPrototype(d.fields()),
                };
                return Ok(step.map_resume(|()| Resume(next)));
            }
        }
    } else {
        None
    };
    pin!(create(cx, instance, prototype)).await
}

async fn create<H>(
    cx: &mut Context<'_, H>,
    instance: Instance,
    prototype: Option<ObjectId>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    Ok(CallStep::Complete(BuiltinStep::Return(
        cx.create(instance, prototype).await?,
    )))
}

fn calendar<H>(cx: &mut Context<'_, H>, value: Value) -> Result<Calendar, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    if matches!(value, Value::Undefined) {
        Ok(Calendar::Iso)
    } else {
        cx.calendar(value, Identifier::Bare)
    }
}

fn unsigned(n: f64) -> Option<u32> {
    if !(0.0..=f64::from(u32::MAX)).contains(&n) {
        return None;
    }
    Some(jillclimb_binary::to_uint32(n))
}

fn date(y: f64, m: f64, d: f64) -> Option<Date> {
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&y) {
        return None;
    }
    Date::new(jillclimb_binary::to_int32(y), unsigned(m)?, unsigned(d)?)
}
