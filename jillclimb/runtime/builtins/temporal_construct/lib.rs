//! Temporal constructors and epoch conversions. Coercions and prototype
//! lookup yield to the VM before advancing to the next observable step.

#![no_std]

use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_duration::Duration;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{Builtin, InstantMethod};
use jillclimb_policy::Fault;
use jillclimb_primitive::Hint;
use jillclimb_temporal::{Calendar, Date, DateTime, Instant, Slots, Time};
use jillclimb_temporal_object::{Class, Context, Error, Identifier, Instance, Integer};
use jillclimb_value::{ObjectId, Value};

/// A partial list of constructor inputs, or a finished value awaiting its
/// derived prototype. No further reply needs the VM argument slots.
#[derive(Clone, Copy, Debug)]
pub struct Resume(After);

impl Resume {
    pub fn check_heap<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        match self.0 {
            After::Number(_, next) => next.check_heap(heap),
            After::Prototype(_, lookup) => lookup.check_heap(heap),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum After {
    Number(Input, jillclimb_primitive::Resume),
    Prototype(Instance, jillclimb_constructor_prototype::Lookup),
}

#[derive(Clone, Copy, Debug)]
enum Input {
    Components(Components),
    Epoch(Epoch, Value),
}

impl Input {
    fn new<E>(builtin: Builtin, call: Call<'_>) -> Result<Self, Error<E>> {
        let target = match (builtin, call.new_target) {
            (Builtin::Instant(InstantMethod::FromEpochMilliseconds), None) => {
                return Ok(Self::Epoch(Epoch::Milliseconds, call.arg(0)));
            }
            (Builtin::Instant(InstantMethod::FromEpochNanoseconds), None) => {
                return Ok(Self::Epoch(Epoch::Nanoseconds(None), call.arg(0)));
            }
            (_, Some(target)) if builtin.is_constructor() => target,
            _ => return Err(ErrorKind::Type.into()),
        };
        let kind = match Class::of(builtin).ok_or(Fault::InvalidState)? {
            Class::Instant => {
                return Ok(Self::Epoch(Epoch::Nanoseconds(Some(target)), call.arg(0)));
            }
            Class::ZonedDateTime => {
                return Ok(Self::Epoch(
                    Epoch::Zoned {
                        target,
                        zone: call.arg(1),
                        calendar: call.arg(2),
                    },
                    call.arg(0),
                ));
            }
            Class::PlainDate => Kind::PlainDate,
            Class::PlainDateTime => Kind::PlainDateTime,
            Class::PlainTime => Kind::PlainTime,
            Class::PlainYearMonth => Kind::PlainYearMonth,
            Class::PlainMonthDay => Kind::PlainMonthDay,
            Class::Duration => Kind::Duration,
        };
        Ok(Self::Components(Components {
            target,
            kind,
            fields: core::array::from_fn(|i| Component::new(call.arg(i))),
            next: 0,
            calendar: Calendar::Iso,
        }))
    }
}

#[derive(Clone, Copy, Debug)]
enum Kind {
    PlainDate,
    PlainDateTime,
    PlainTime,
    PlainMonthDay,
    PlainYearMonth,
    Duration,
}

/// Numeric components and bare calendar names both reject `BigInt`. Preserve
/// the type until the field's turn so earlier coercions can still run.
#[derive(Clone, Copy, Debug)]
struct Component(Packed);

impl Component {
    const fn new(value: Value) -> Self {
        Self(match value {
            Value::Undefined => Packed::Undefined,
            Value::Null => Packed::Null,
            Value::Boolean(v) => Packed::Boolean(v),
            Value::Number(v) => Packed::Number(Unaligned(v)),
            Value::Object(v) => Packed::Object(Unaligned(v)),
            Value::String(v) => Packed::String(Unaligned(v)),
            Value::Symbol(v) => Packed::Symbol(Unaligned(v)),
            Value::BigInt(_) => Packed::BigInt,
        })
    }

    const fn get(self) -> Value {
        match self.0 {
            Packed::Undefined => Value::Undefined,
            Packed::Null => Value::Null,
            Packed::Boolean(v) => Value::Boolean(v),
            Packed::Number(v) => Value::Number(v.0),
            Packed::Object(v) => Value::Object(v.0),
            Packed::String(v) => Value::String(v.0),
            Packed::Symbol(v) => Value::Symbol(v.0),
            Packed::BigInt => Value::BigInt(jillclimb_value::BigIntId::ZERO),
        }
    }

    const fn number(self) -> Option<f64> {
        if let Packed::Number(v) = self.0 {
            Some(v.0)
        } else {
            None
        }
    }
}

// Keep the typed ID or number inline, with one byte of tag per field.
// Copy the payload out by value, never borrow the unaligned member.
#[repr(C, packed)]
#[derive(Clone, Copy, Debug)]
struct Unaligned<T: Copy>(T);

#[derive(Clone, Copy, Debug)]
enum Packed {
    Undefined,
    Null,
    Boolean(bool),
    Number(Unaligned<f64>),
    Object(Unaligned<ObjectId>),
    String(Unaligned<jillclimb_value::StringId>),
    Symbol(Unaligned<jillclimb_value::SymbolId>),
    BigInt,
}

#[derive(Clone, Copy, Debug)]
struct Components {
    target: ObjectId,
    // Numeric conversions overwrite their operand in place, leaving each
    // unread component intact when coercion invokes guest code.
    fields: [Component; 10],
    next: u8,
    kind: Kind,
    calendar: Calendar,
}

impl Components {
    const fn field(self) -> Field {
        match (self.kind, self.next) {
            (Kind::PlainDate | Kind::PlainDateTime, 0..3)
            | (Kind::PlainYearMonth | Kind::PlainMonthDay, 0..2) => Field::Required,
            (Kind::PlainDate, 3)
            | (Kind::PlainDateTime, 9)
            | (Kind::PlainYearMonth | Kind::PlainMonthDay, 2) => Field::Calendar,
            (Kind::PlainTime, 0..6) | (Kind::PlainDateTime, 3..9) | (Kind::Duration, 0..10) => {
                Field::Optional(0.0)
            }
            (Kind::PlainYearMonth, 3) => Field::Optional(1.0),
            (Kind::PlainMonthDay, 3) => Field::Optional(1972.0),
            _ => Field::Done,
        }
    }

    fn finish(self) -> Option<Instance> {
        let [first, second, third, fourth, ..] = self.fields;
        let slots = match self.kind {
            Kind::Duration => {
                let mut numbers = [0.0; 10];
                for (out, field) in numbers.iter_mut().zip(self.fields) {
                    *out = field.number()?;
                }
                return Duration::new(numbers).map(Instance::Duration);
            }
            Kind::PlainTime => Slots::PlainTime(self.time(0)?),
            Kind::PlainMonthDay => {
                Slots::PlainMonthDay(date(fourth, first, second)?, self.calendar)
            }
            Kind::PlainYearMonth => {
                Slots::PlainYearMonth(date(first, second, fourth)?, self.calendar)
            }
            Kind::PlainDate => Slots::PlainDate(date(first, second, third)?, self.calendar),
            Kind::PlainDateTime => Slots::PlainDateTime(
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
            *out = unsigned(number.number()?)?;
        }
        Time::new(fields)
    }

    fn advance<E>(&mut self) -> Result<(), Fault<E>> {
        self.next = self.next.checked_add(1).ok_or(Fault::Overflow)?;
        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
enum Epoch {
    Milliseconds,
    Nanoseconds(Option<ObjectId>),
    Zoned {
        target: ObjectId,
        zone: Value,
        calendar: Value,
    },
}

impl Epoch {
    fn finish<H>(
        self,
        cx: &mut Context<'_, H>,
        value: Value,
    ) -> Result<(Instance, Option<ObjectId>), Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let ns = if matches!(self, Self::Milliseconds) {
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
        let (slots, target) = match self {
            Self::Milliseconds => (Slots::Instant(instant), None),
            Self::Nanoseconds(target) => (Slots::Instant(instant), target),
            Self::Zoned {
                target,
                zone,
                calendar: name,
            } => {
                let zone = cx.zone(zone, Identifier::Bare)?;
                let calendar = calendar(cx, name)?;
                (Slots::ZonedDateTime(instant, zone, calendar), Some(target))
            }
        };
        Ok((Instance::new(slots)?, target))
    }
}

enum Field {
    Required,
    Optional(f64),
    Calendar,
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
    let input = Input::new(builtin, call)?;
    pin!(advance(cx, input, None)).await
}

pub async fn resume<H>(
    cx: &mut Context<'_, H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    resume.check_heap(cx.heap)?;
    let value = match result {
        Ok(value) => value,
        Err(thrown) => return Ok(CallStep::Complete(BuiltinStep::Throw(thrown))),
    };
    let (instance, lookup) = match resume.0 {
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
                return pin!(advance(cx, input, Some(v))).await;
            }
            return Ok(step.map_resume(|next| Resume(After::Number(input, next))));
        }
        After::Prototype(instance, lookup) => (instance, lookup),
    };
    let prototype = lookup
        .finish(cx.host, cx.budget, cx.heap, value)?
        .ok_or(ErrorKind::Type)?;
    pin!(create(cx, instance, Some(prototype))).await
}

async fn advance<H>(
    cx: &mut Context<'_, H>,
    mut input: Input,
    mut primitive: Option<Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let (instance, target) = loop {
        cx.budget.charge_fuel(cx.host, 1).await?;
        let arg = match &mut input {
            Input::Epoch(_, value) => *value,
            Input::Components(state) => {
                let arg = state
                    .fields
                    .get(usize::from(state.next))
                    .map_or(Value::Undefined, |v| v.get());
                match state.field() {
                    Field::Done => {
                        break (state.finish().ok_or(ErrorKind::Range)?, Some(state.target));
                    }
                    Field::Calendar => {
                        state.calendar = calendar(cx, arg)?;
                        state.advance()?;
                        continue;
                    }
                    Field::Optional(default) if matches!(arg, Value::Undefined) => {
                        Value::Number(default)
                    }
                    Field::Required | Field::Optional(_) => arg,
                }
            }
        };
        let value = if let Some(v) = primitive.take() {
            v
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
        match &mut input {
            Input::Epoch(epoch, _) => break epoch.finish(cx, value)?,
            Input::Components(state) => {
                let conversion = if matches!(state.kind, Kind::Duration) {
                    Integer::Exact
                } else {
                    Integer::Truncated
                };
                *state
                    .fields
                    .get_mut(usize::from(state.next))
                    .ok_or(Fault::InvalidState)? =
                    Component::new(Value::Number(cx.integer(value, conversion)?));
                state.advance()?;
            }
        }
    };
    let prototype = if let Some(target) = target {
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
                return Ok(step.map_resume(|lookup| Resume(After::Prototype(instance, lookup))));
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
        pin!(cx.create(instance, prototype)).await?,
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

fn date(year: Component, month: Component, day: Component) -> Option<Date> {
    let y = year.number()?;
    if !(f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(&y) {
        return None;
    }
    Date::new(
        jillclimb_binary::to_int32(y),
        unsigned(month.number()?)?,
        unsigned(day.number()?)?,
    )
}
