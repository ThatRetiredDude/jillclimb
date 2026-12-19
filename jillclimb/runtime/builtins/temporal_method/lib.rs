//! Temporal prototype operations. All observable reads use the same
//! iterative dispatcher before a result is published to the guest heap.

#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_duration::Duration;
use jillclimb_heap::{Heap, HeapHost};
use jillclimb_intrinsic::{Builtin, Key};
use jillclimb_policy::Fault;
use jillclimb_temporal::{Overflow, Slots, Temporal, Zone};
use jillclimb_temporal_input::Input;
use jillclimb_temporal_object::{Class, Context, Error, Identifier, Instance, Operand, options};
use jillclimb_temporal_ops::{Position, equal, to_zoned, transition, with_time};
use jillclimb_temporal_options::{Direction, Output, Progress, Relative, State as Arithmetic};
use jillclimb_temporal_read::{Cast, Request};
use jillclimb_value::{ObjectId, Value};

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    state: State,
    reader: jillclimb_temporal_read::Resume,
}

impl Resume {
    pub fn check_heap<H>(&self, heap: &Heap<H>) -> Result<(), Fault<H::Error>>
    where
        H: HeapHost,
    {
        self.reader.check_heap(heap)
    }
}

#[derive(Clone, Copy, Debug)]
enum State {
    Display(jillclimb_temporal_display::Read),
    Operand(Action, Input),
    Arithmetic(ObjectId, Arithmetic, Option<Slots>),
    // Preserve the receiver and every duration field across the getter.
    // The cached day-time total can be derived from those fields.
    Overflow(Temporal, [f64; 10]),
    DateZone(ObjectId, ObjectId),
    DateTime(ObjectId, Zone),
    Transition(ObjectId),
    ToZoned(ObjectId, Zone),
}

impl State {
    fn step<H>(self, cx: &mut Context<'_, H>, input: Value) -> Result<Step, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        match self {
            Self::Display(read) => {
                let plan = read.accept(cx, input)?;
                Ok(Step::display(plan))
            }
            Self::Operand(action, source) => Step::operand(cx, action, source, Some(input)),
            Self::Arithmetic(id, plan, other) => match plan.accept(cx, input)? {
                Progress::Next(next) => Step::arithmetic(cx, id, next, other),
                Progress::Relative(pending, relative) => Ok(Step::Operand(
                    Action::Relative(id, pending),
                    Input::relative(cx, relative)?,
                )),
            },
            Self::Overflow(receiver, duration) => {
                let overflow = cx.overflow(input)?;
                let duration = Duration::new(duration).ok_or(Fault::InvalidState)?;
                Ok(Step::Create(jillclimb_temporal_ops::add(
                    Instance::Value(receiver),
                    duration,
                    overflow,
                )?))
            }
            Self::DateZone(receiver, options) => {
                if matches!(input, Value::Undefined) {
                    let zone = cx.zone(Value::Object(options), Identifier::Like)?;
                    return Step::clock(cx, receiver, Some(zone), Value::Undefined);
                }
                let zone = cx.zone(input, Identifier::Like)?;
                Ok(Step::Read(
                    Self::DateTime(receiver, zone),
                    Request::Property(options, "plainTime", Cast::Raw),
                ))
            }
            Self::DateTime(receiver, zone) => Step::clock(cx, receiver, Some(zone), input),
            Self::Transition(receiver) => {
                transition(cx, Value::Object(receiver), input).map(Step::transition)
            }
            Self::ToZoned(receiver, zone) => {
                to_zoned(cx, Value::Object(receiver), zone, input).map(Step::Create)
            }
        }
    }
}

// Converting the other operand, and for differences checking the calendars,
// must precede any options error. Some additions ignore options entirely.
type PendingOptions = Result<Option<ObjectId>, ErrorKind>;

#[derive(Clone, Copy, Debug)]
enum Action {
    From(Operand),
    Create,
    First(Operand),
    Last(Position),
    Add(ObjectId, PendingOptions),
    Subtract(ObjectId, PendingOptions),
    Equal(ObjectId),
    Clock(ObjectId, Option<Zone>),
    Difference(ObjectId, Direction, PendingOptions),
    Relative(ObjectId, Relative),
}

enum Step {
    Operand(Action, Input),
    Read(State, Request),
    Create(Instance),
    Display(jillclimb_temporal_display::Ready),
    Return(Value),
}

impl Step {
    fn operand<H>(
        cx: &mut Context<'_, H>,
        action: Action,
        mut source: Input,
        input: Option<Value>,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let opts = if let Action::From(opts) = action {
            opts.get()
        } else {
            Value::Undefined
        };
        if let Some(request) = source.advance(cx, opts, input)? {
            return Ok(Self::Read(State::Operand(action, source), request));
        }
        let value = source.finish(cx)?;
        Self::apply(cx, action, value)
    }

    fn arithmetic<H>(
        cx: &Context<'_, H>,
        id: ObjectId,
        plan: Arithmetic,
        other: Option<Slots>,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        if let Some(request) = plan.next() {
            return Ok(Self::Read(State::Arithmetic(id, plan, other), request));
        }
        let receiver = cx.instance(Value::Object(id))?.ok_or(Fault::InvalidState)?;
        Ok(match plan.finish(receiver, other)? {
            Output::Instance(value) => Self::Create(value),
            Output::Number(n) => Self::Return(Value::Number(n)),
        })
    }

    fn apply<H>(
        cx: &mut Context<'_, H>,
        action: Action,
        value: Instance,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        match action {
            Action::From(_) | Action::Create => Ok(Self::Create(value)),
            Action::First(second) => {
                let left = Position::new(value).ok_or(Fault::InvalidState)?;
                Ok(Self::Operand(
                    Action::Last(left),
                    Input::new(cx, value.class(), second.get())?,
                ))
            }
            Action::Last(left) => {
                let right = Position::new(value).ok_or(Fault::InvalidState)?;
                let number = match left.cmp(&right) {
                    Ordering::Less => -1.0,
                    Ordering::Equal => 0.0,
                    Ordering::Greater => 1.0,
                };
                Ok(Self::Return(Value::Number(number)))
            }
            Action::Equal(id) => {
                let original = cx.instance(Value::Object(id))?.ok_or(Fault::InvalidState)?;
                Ok(Self::Return(Value::Boolean(equal(original, value))))
            }
            Action::Add(id, opts) | Action::Subtract(id, opts) => {
                let Instance::Duration(d) = value else {
                    return Err(Fault::InvalidState.into());
                };
                let duration = if matches!(action, Action::Subtract(..)) {
                    d.negated()
                } else {
                    d
                };
                Self::add(cx, id, opts, duration)
            }
            Action::Relative(id, plan) => {
                let Instance::Value(relative) = value else {
                    return Err(Fault::InvalidState.into());
                };
                Self::arithmetic(cx, id, plan.resume(), Some(relative.slots()))
            }
            Action::Difference(id, direction, opts) => {
                let Instance::Value(end) = value else {
                    return Err(Fault::InvalidState.into());
                };
                let Some(Instance::Value(start)) = cx.instance(Value::Object(id))? else {
                    return Err(Fault::InvalidState.into());
                };
                if start.slots().calendar() != end.slots().calendar() {
                    return Err(ErrorKind::Range.into());
                }
                let plan = Arithmetic::for_difference(direction, start, opts?);
                Self::arithmetic(cx, id, plan, Some(end.slots()))
            }
            Action::Clock(id, zone) => {
                let Instance::Value(t) = value else {
                    return Err(Fault::InvalidState.into());
                };
                let Slots::PlainTime(time) = t.slots() else {
                    return Err(Fault::InvalidState.into());
                };
                with_time(cx, Value::Object(id), zone, Some(time)).map(Self::Create)
            }
        }
    }

    fn add<H>(
        cx: &Context<'_, H>,
        id: ObjectId,
        opts: PendingOptions,
        duration: Duration,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let receiver = cx.instance(Value::Object(id))?.ok_or(Fault::InvalidState)?;
        if let Instance::Value(original) = receiver
            && !matches!(receiver.class(), Class::Instant | Class::PlainTime)
            && let Some(id) = opts?
        {
            return Ok(Self::Read(
                State::Overflow(original, duration.fields()),
                Request::Property(id, "overflow", Cast::Text),
            ));
        }
        Ok(Self::Create(jillclimb_temporal_ops::add(
            receiver,
            duration,
            Overflow::Constrain,
        )?))
    }

    fn clock<H>(
        cx: &mut Context<'_, H>,
        id: ObjectId,
        zone: Option<Zone>,
        value: Value,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        if matches!(value, Value::Undefined) {
            return with_time(cx, Value::Object(id), zone, None).map(Self::Create);
        }
        Ok(Self::Operand(
            Action::Clock(id, zone),
            Input::new(cx, Class::PlainTime, value)?,
        ))
    }

    const fn display(progress: jillclimb_temporal_display::Progress) -> Self {
        match progress {
            jillclimb_temporal_display::Progress::Read(read) => {
                Self::Read(State::Display(read), read.request())
            }
            jillclimb_temporal_display::Progress::Ready(plan) => Self::Display(plan),
        }
    }

    fn member<H>(
        cx: &mut Context<'_, H>,
        id: ObjectId,
        receiver: Instance,
        key: &str,
        arg: Value,
        opts: Value,
    ) -> Result<Self, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        let class = receiver.class();
        let operand = match key {
            "equals" => Some((Action::Equal(id), class)),
            "until" => Some((
                Action::Difference(id, Direction::Until, options(opts)),
                class,
            )),
            "since" => Some((
                Action::Difference(id, Direction::Since, options(opts)),
                class,
            )),
            "add" => Some((Action::Add(id, options(opts)), Class::Duration)),
            "subtract" => Some((Action::Subtract(id, options(opts)), Class::Duration)),
            _ => None,
        };
        if let Some((action, target)) = operand {
            return Ok(Self::Operand(action, Input::new(cx, target, arg)?));
        }
        if matches!(key, "toString" | "toJSON") {
            let opts = if key == "toJSON" {
                Value::Undefined
            } else {
                arg
            };
            return Ok(Self::display(jillclimb_temporal_display::Progress::new(
                class,
                Value::Object(id),
                opts,
            )?));
        }
        if key == "getTimeZoneTransition" {
            return match arg {
                Value::Object(options) => Ok(Self::Read(
                    State::Transition(id),
                    Request::Property(options, "direction", Cast::Text),
                )),
                Value::String(_) => transition(cx, Value::Object(id), arg).map(Self::transition),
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
            if let Some(options) = options(opts)? {
                return Ok(Self::Read(
                    State::ToZoned(id, zone),
                    Request::Property(options, "disambiguation", Cast::Text),
                ));
            }
            return to_zoned(cx, Value::Object(id), zone, Value::Undefined).map(Self::Create);
        }
        if key == "toZonedDateTime" && class == Class::PlainDate {
            if let Value::Object(options) = arg {
                return Ok(Self::Read(
                    State::DateZone(id, options),
                    Request::Property(options, "timeZone", Cast::Raw),
                ));
            }
            let zone = cx.zone(arg, Identifier::Like)?;
            return Self::clock(cx, id, Some(zone), Value::Undefined);
        }
        if key == "withPlainTime" || (key == "toPlainDateTime" && class == Class::PlainDate) {
            return Self::clock(cx, id, None, arg);
        }
        if matches!(key, "round" | "total") {
            let plan = if key == "round" {
                Arithmetic::round(cx, receiver, arg)?
            } else {
                Arithmetic::total(cx, arg)?
            };
            return Self::arithmetic(cx, id, plan, None);
        }
        if key == "with" {
            return Ok(Self::Operand(
                Action::From(Operand::new(opts)),
                Input::partial(cx, receiver, arg)?,
            ));
        }
        if key == "toPlainDate"
            && matches!(class, Class::PlainMonthDay | Class::PlainYearMonth)
            && let Instance::Value(t) = receiver
        {
            return Ok(Self::Operand(
                Action::Create,
                Input::to_date(t.slots(), arg)?,
            ));
        }
        if key == "valueOf" {
            return Err(ErrorKind::Type.into());
        }
        jillclimb_temporal_ops::convert(cx, receiver, key, arg).map(Self::Create)
    }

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
    let arg = call.arg(0);
    let opts = call.arg(1);
    let step = if def.owner == class.prototype() {
        let Value::Object(id) = call.receiver else {
            return Err(ErrorKind::Type.into());
        };
        let receiver = cx
            .instance(call.receiver)?
            .filter(|v| v.class() == class)
            .ok_or(ErrorKind::Type)?;
        Step::member(cx, id, receiver, key, arg, opts)?
    } else {
        let action = match key {
            "from" => Action::From(Operand::new(opts)),
            // Duration comparison needs two complete operands in the VM registers.
            "compare" if class == Class::Duration => return Err(Fault::Unsupported.into()),
            "compare" => Action::First(Operand::new(opts)),
            _ => return Err(Fault::InvalidState.into()),
        };
        Step::Operand(action, Input::new(cx, class, arg)?)
    };
    pin!(advance(cx, step)).await
}

pub async fn resume<H>(
    cx: &mut Context<'_, H>,
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let step = pin!(jillclimb_temporal_read::resume(cx, next.reader, result)).await?;
    let CallStep::Complete(BuiltinStep::Return(value)) = step else {
        return Ok(step.map_resume(|reader| Resume { reader, ..next }));
    };
    let step = next.state.step(cx, value)?;
    pin!(advance(cx, step)).await
}

async fn advance<H>(
    cx: &mut Context<'_, H>,
    mut step: Step,
) -> Result<CallStep<Resume>, Error<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let result = loop {
        step = match step {
            Step::Read(state, request) => {
                let step = pin!(jillclimb_temporal_read::begin(cx, request)).await?;
                let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                    return Ok(step.map_resume(|reader| Resume { state, reader }));
                };
                state.step(cx, value)?
            }
            Step::Operand(action, source) => Step::operand(cx, action, source, None)?,
            Step::Create(instance) => break pin!(cx.create(instance, None)).await?,
            Step::Display(plan) => break pin!(plan.finish(cx)).await?,
            Step::Return(value) => break value,
        };
    };
    Ok(CallStep::Complete(BuiltinStep::Return(result)))
}
