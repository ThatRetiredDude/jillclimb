//! Temporal prototype operations. All observable reads use the same
//! iterative dispatcher before a result is published to the guest heap.

#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use bigint_store::BigIntHost;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::HeapHost;
use intrinsic::{Builtin, Key};
use policy::Fault;
use temporal::{Calendar, DateTime, Offset, Overflow, Slots, Time, Zone};
use temporal_input::Input;
use temporal_object::{Class, Context, Error, Identifier, Instance, options};
use temporal_options::{Operation, Output, State as Arithmetic};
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
    Operand(Action, Input),
    Arithmetic(Arithmetic, Option<Slots>),
    DateZone,
    DateTime(Zone),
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
            Self::Operand(action, ref mut source) => {
                let opts = if matches!(action, Action::From) {
                    call.arg(1)
                } else {
                    Value::Undefined
                };
                if let Some(request) = source.advance(cx, opts, input)? {
                    return Ok(Step::Read(request));
                }
                let value = source.finish(cx)?;
                self.apply(cx, call, action, value)
            }
            Self::Arithmetic(mut plan, other) => {
                let value = input.ok_or(Fault::InvalidState)?;
                if let Some(relative) = plan.accept(cx, value)? {
                    return Ok(self.operand(Action::Relative(plan), Input::relative(cx, relative)?));
                }
                self.arithmetic(cx, call, plan, other)
            }
            Self::DateZone => {
                let value = input.ok_or(Fault::InvalidState)?;
                if matches!(value, Value::Undefined) {
                    let zone = cx.zone(call.arg(0), Identifier::Like)?;
                    return self.clock(cx, call, Some(zone), Value::Undefined);
                }
                let zone = cx.zone(value, Identifier::Like)?;
                let Value::Object(id) = call.arg(0) else {
                    return Err(Fault::InvalidState.into());
                };
                *self = Self::DateTime(zone);
                Ok(Step::Read(Request::Property(id, "plainTime", Cast::Raw)))
            }
            Self::DateTime(zone) => {
                self.clock(cx, call, Some(zone), input.ok_or(Fault::InvalidState)?)
            }
            Self::Transition => transition(cx, call.receiver, input.ok_or(Fault::InvalidState)?),
            Self::ToZoned(zone) => {
                to_zoned(cx, call.receiver, zone, input.ok_or(Fault::InvalidState)?)
            }
        }
    }

    const fn operand(&mut self, action: Action, source: Input) -> Step {
        *self = Self::Operand(action, source);
        Step::Continue
    }

    fn arithmetic<H>(
        &mut self,
        cx: &Context<'_, H>,
        call: Call<'_>,
        plan: Arithmetic,
        other: Option<Slots>,
    ) -> Result<Step, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        if let Some(request) = plan.next() {
            *self = Self::Arithmetic(plan, other);
            return Ok(Step::Read(request));
        }
        let receiver = cx.instance(call.receiver)?.ok_or(Fault::InvalidState)?;
        Ok(match plan.finish(receiver, other)? {
            Output::Instance(value) => Step::Create(value),
            Output::Number(n) => Step::Return(Value::Number(n)),
        })
    }

    fn apply<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        call: Call<'_>,
        action: Action,
        value: Instance,
    ) -> Result<Step, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        match action {
            Action::From | Action::Create => Ok(Step::Create(value)),
            Action::First => {
                let left = Position::new(value).ok_or(Fault::InvalidState)?;
                Ok(self.operand(
                    Action::Last {
                        day: left.day,
                        ns: left.ns,
                    },
                    Input::new(cx, value.class(), call.arg(1))?,
                ))
            }
            Action::Last { day, ns } => {
                let left = Position { day, ns };
                let right = Position::new(value).ok_or(Fault::InvalidState)?;
                let number = match left.cmp(&right) {
                    Ordering::Less => -1.0,
                    Ordering::Equal => 0.0,
                    Ordering::Greater => 1.0,
                };
                Ok(Step::Return(Value::Number(number)))
            }
            Action::Equal => {
                let original = cx.instance(call.receiver)?.ok_or(Fault::InvalidState)?;
                Ok(Step::Return(Value::Boolean(equal(original, value))))
            }
            Action::Relative(plan) => {
                let Instance::Value(relative) = value else {
                    return Err(Fault::InvalidState.into());
                };
                self.arithmetic(cx, call, plan, Some(relative.slots()))
            }
            Action::Difference(op) => {
                let Instance::Value(end) = value else {
                    return Err(Fault::InvalidState.into());
                };
                let Some(Instance::Value(start)) = cx.instance(call.receiver)? else {
                    return Err(Fault::InvalidState.into());
                };
                if start.slots().calendar() != end.slots().calendar() {
                    return Err(ErrorKind::Range.into());
                }
                let plan = Arithmetic::new(cx, op, Instance::Value(start), call.arg(1))?;
                self.arithmetic(cx, call, plan, Some(end.slots()))
            }
            Action::Clock(zone) => {
                let Instance::Value(t) = value else {
                    return Err(Fault::InvalidState.into());
                };
                let Slots::PlainTime(time) = t.slots() else {
                    return Err(Fault::InvalidState.into());
                };
                with_time(cx, call.receiver, zone, Some(time))
            }
        }
    }

    fn clock<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        call: Call<'_>,
        zone: Option<Zone>,
        value: Value,
    ) -> Result<Step, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        if matches!(value, Value::Undefined) {
            return with_time(cx, call.receiver, zone, None);
        }
        Ok(self.operand(
            Action::Clock(zone),
            Input::new(cx, Class::PlainTime, value)?,
        ))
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
        if key == "from" {
            return Ok(self.operand(Action::From, Input::new(cx, class, arg)?));
        }
        if key == "compare" {
            if class == Class::Duration {
                // TODO(anp) Route duration comparison through metered VM work registers.
                return Err(Fault::Unsupported.into());
            }
            return Ok(self.operand(Action::First, Input::new(cx, class, arg)?));
        }
        if key == "equals" {
            return Ok(self.operand(Action::Equal, Input::new(cx, class, arg)?));
        }
        if key == "toZonedDateTime" && class == Class::PlainDate {
            if let Value::Object(id) = arg {
                *self = Self::DateZone;
                return Ok(Step::Read(Request::Property(id, "timeZone", Cast::Raw)));
            }
            let zone = cx.zone(arg, Identifier::Like)?;
            return self.clock(cx, call, Some(zone), Value::Undefined);
        }
        if key == "withPlainTime" || (key == "toPlainDateTime" && class == Class::PlainDate) {
            return self.clock(cx, call, None, arg);
        }
        let receiver = cx.instance(call.receiver)?.ok_or(Fault::InvalidState)?;
        if matches!(key, "until" | "since") {
            let op = if key == "until" {
                Operation::Until
            } else {
                Operation::Since
            };
            return Ok(self.operand(Action::Difference(op), Input::new(cx, class, arg)?));
        }
        if matches!(key, "round" | "total") {
            let op = if key == "round" {
                Operation::Round
            } else {
                Operation::Total
            };
            let plan = Arithmetic::new(cx, op, receiver, arg)?;
            return self.arithmetic(cx, call, plan, None);
        }
        if key == "with" {
            return Ok(self.operand(Action::From, Input::partial(cx, receiver, arg)?));
        }
        if key == "toPlainDate"
            && matches!(class, Class::PlainMonthDay | Class::PlainYearMonth)
            && let Instance::Value(t) = receiver
        {
            return Ok(self.operand(Action::Create, Input::to_date(t.slots(), arg)?));
        }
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

#[derive(Clone, Copy, Debug)]
enum Action {
    From,
    Create,
    First,
    Last { day: i32, ns: i64 },
    Equal,
    Clock(Option<Zone>),
    Difference(Operation),
    Relative(Arithmetic),
}

/// Calendar and zone identities do not affect ordering. Split days and
/// nanoseconds keep the suspended method aligned to a machine word.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Position {
    day: i32,
    ns: i64,
}

impl Position {
    const fn new(instance: Instance) -> Option<Self> {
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

enum Step {
    Continue,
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
            Step::Continue => {}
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
        // TODO(anp) Add arithmetic and locale-sensitive formatting.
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

fn equal(a: Instance, b: Instance) -> bool {
    if let (Instance::Value(a), Instance::Value(b)) = (a, b)
        && let (Slots::ZonedDateTime(x, z, c), Slots::ZonedDateTime(y, w, d)) =
            (a.slots(), b.slots())
    {
        return x == y && c == d && z.equivalent(w);
    }
    a == b
}

fn with_time<H>(
    cx: &Context<'_, H>,
    receiver: Value,
    zone: Option<Zone>,
    time: Option<Time>,
) -> Result<Step, Error<H::Error>>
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
    Ok(Step::new(slots)?)
}
