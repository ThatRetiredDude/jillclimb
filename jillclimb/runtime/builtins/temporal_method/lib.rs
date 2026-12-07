//! Temporal prototype operations. All observable reads use the same
//! iterative dispatcher before a result is published to the guest heap.

#![no_std]
#![forbid(unsafe_code)]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_duration::Duration;
use jillclimb_heap::HeapHost;
use jillclimb_intrinsic::{Builtin, Key};
use jillclimb_policy::Fault;
use jillclimb_temporal::{Overflow, Slots, Zone};
use jillclimb_temporal_input::Input;
use jillclimb_temporal_object::{Class, Context, Error, Identifier, Instance, options};
use jillclimb_temporal_ops::{Position, equal, to_zoned, transition, with_time};
use jillclimb_temporal_options::{Operation, Output, State as Arithmetic};
use jillclimb_temporal_read::{Cast, Request};
use jillclimb_value::Value;

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    state: State,
    reader: jillclimb_temporal_read::Resume,
}

#[derive(Clone, Copy, Debug)]
enum State {
    Start(Class, &'static str),
    Display(jillclimb_temporal_display::State),
    Operand(Action, Input),
    Arithmetic(Arithmetic, Option<Slots>),
    Overflow([f64; 10]),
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
            Self::Overflow(fields) => {
                let duration = Duration::new(fields).ok_or(Fault::InvalidState)?;
                let overflow = cx.overflow(input.ok_or(Fault::InvalidState)?)?;
                let receiver = cx.instance(call.receiver)?.ok_or(Fault::InvalidState)?;
                Ok(Step::Create(jillclimb_temporal_ops::add(
                    receiver, duration, overflow,
                )?))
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
            Self::Transition => transition(cx, call.receiver, input.ok_or(Fault::InvalidState)?)
                .map(Step::transition),
            Self::ToZoned(zone) => {
                to_zoned(cx, call.receiver, zone, input.ok_or(Fault::InvalidState)?)
                    .map(Step::Create)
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
                    Action::Last(left),
                    Input::new(cx, value.class(), call.arg(1))?,
                ))
            }
            Action::Last(left) => {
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
            Action::Add | Action::Subtract => {
                let Instance::Duration(d) = value else {
                    return Err(Fault::InvalidState.into());
                };
                let duration = if matches!(action, Action::Subtract) {
                    d.negated()
                } else {
                    d
                };
                self.add(cx, call, duration)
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
                with_time(cx, call.receiver, zone, Some(time)).map(Step::Create)
            }
        }
    }

    fn add<H>(
        &mut self,
        cx: &Context<'_, H>,
        call: Call<'_>,
        duration: Duration,
    ) -> Result<Step, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let receiver = cx.instance(call.receiver)?.ok_or(Fault::InvalidState)?;
        if !matches!(
            receiver.class(),
            Class::Instant | Class::PlainTime | Class::Duration
        ) && let Some(id) = options(call.arg(1))?
        {
            *self = Self::Overflow(duration.fields());
            return Ok(Step::Read(Request::Property(id, "overflow", Cast::Text)));
        }
        Ok(Step::Create(jillclimb_temporal_ops::add(
            receiver,
            duration,
            Overflow::Constrain,
        )?))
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
            return with_time(cx, call.receiver, zone, None).map(Step::Create);
        }
        Ok(self.operand(
            Action::Clock(zone),
            Input::new(cx, Class::PlainTime, value)?,
        ))
    }

    fn display(&mut self, plan: jillclimb_temporal_display::State) -> Step {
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
        let (action, target) = match key {
            "from" => (Action::From, class),
            "equals" => (Action::Equal, class),
            // Duration comparison needs two complete operands in the VM registers.
            "compare" if class == Class::Duration => return Err(Fault::Unsupported.into()),
            "compare" => (Action::First, class),
            "until" => (Action::Difference(Operation::Until), class),
            "since" => (Action::Difference(Operation::Since), class),
            "add" => (Action::Add, Class::Duration),
            "subtract" => (Action::Subtract, Class::Duration),
            _ => return self.member(cx, call, class, key),
        };
        Ok(self.operand(action, Input::new(cx, target, call.arg(0))?))
    }

    fn member<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        call: Call<'_>,
        class: Class,
        key: &str,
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
            return Ok(self.display(jillclimb_temporal_display::State::new(class, opts)?));
        }
        if key == "getTimeZoneTransition" {
            return match arg {
                Value::Object(id) => {
                    *self = Self::Transition;
                    Ok(Step::Read(Request::Property(id, "direction", Cast::Text)))
                }
                Value::String(_) => transition(cx, call.receiver, arg).map(Step::transition),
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
            return to_zoned(cx, call.receiver, zone, Value::Undefined).map(Step::Create);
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
        jillclimb_temporal_ops::convert(cx, receiver, key, arg).map(Step::Create)
    }
}

#[derive(Clone, Copy, Debug)]
enum Action {
    From,
    Create,
    First,
    Last(Position),
    Add,
    Subtract,
    Equal,
    Clock(Option<Zone>),
    Difference(Operation),
    Relative(Arithmetic),
}

enum Step {
    Continue,
    Read(Request),
    Create(Instance),
    Display(jillclimb_temporal_display::State),
    Return(Value),
}

impl Step {
    const fn transition(instance: Option<Instance>) -> Self {
        match instance {
            Some(value) => Self::Create(value),
            None => Self::Return(Value::Null),
        }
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
    let step = pin!(jillclimb_temporal_read::resume(cx, next.reader, result)).await?;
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
                let step = pin!(jillclimb_temporal_read::begin(cx, request)).await?;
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
