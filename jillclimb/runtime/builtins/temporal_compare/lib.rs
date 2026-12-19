//! Ordered `Temporal.Duration.compare` operand and option conversions.
//! Completed operands occupy metered registers in the native VM frame.
#![no_std]

use core::cmp::Ordering;
use core::pin::pin;

use jillclimb_bigint_store::BigIntHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind, WorkStep};
use jillclimb_duration::{Duration, Unit};
use jillclimb_heap::{Heap, HeapHost, PendingGetter};
use jillclimb_policy::Fault;
use jillclimb_temporal::Slots;
use jillclimb_temporal_input::Input;
use jillclimb_temporal_object::{Class, Error, Instance, options};
use jillclimb_temporal_read::{Cast, Request};
use jillclimb_value::Value;

pub use jillclimb_temporal_object::Context;

const FIELDS: usize = Unit::ALL.len();

#[derive(Clone, Copy, Debug)]
pub struct Resume(Pending);

#[derive(Clone, Copy, Debug)]
enum Pending {
    Prepare(PendingGetter<[Value; 3]>),
    Read(Input, jillclimb_temporal_read::Resume<Phase>),
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    First,
    Second,
    RelativeTo,
    Relative,
}

impl Phase {
    fn advance<H>(
        &mut self,
        cx: &mut Context<'_, H>,
        input: &mut Input,
        operands: &mut Operands<'_>,
        mut value: Option<Value>,
    ) -> Result<Step, Error<H::Error>>
    where
        H: HeapHost + BigIntHost,
    {
        loop {
            if matches!(self, Self::RelativeTo) {
                let relative = value.take().ok_or(Fault::InvalidState)?;
                if matches!(relative, Value::Undefined) {
                    return operands.compare(None);
                }
                *input = Input::relative(cx, relative)?;
                *self = Self::Relative;
            }
            if let Some(request) = input.advance(cx, Value::Undefined, value.take())? {
                return Ok(Step::Read(request));
            }
            match input.finish(cx)? {
                Instance::Duration(d) if matches!(self, Self::First) => {
                    *operands.first = d.fields().map(Value::Number);
                    let [right, ..] = *operands.second;
                    *input = Input::new(cx, Class::Duration, right)?;
                    *self = Self::Second;
                }
                Instance::Duration(d) if matches!(self, Self::Second) => {
                    let [_, opts, ..] = *operands.second;
                    *operands.second = d.fields().map(Value::Number);
                    // Even identical operands observe and validate relativeTo.
                    let Some(id) = options(opts)? else {
                        return operands.compare(None);
                    };
                    *self = Self::RelativeTo;
                    return Ok(Step::Read(Request::Property(id, "relativeTo", Cast::Raw)));
                }
                Instance::Value(t) if matches!(self, Self::Relative) => {
                    return operands.compare(Some(t.slots()));
                }
                Instance::Value(_) | Instance::Duration(_) => {
                    return Err(Fault::InvalidState.into());
                }
            }
        }
    }
}

enum Step {
    Read(Request),
    Result(f64),
}

struct Operands<'a> {
    first: &'a mut [Value; FIELDS],
    second: &'a mut [Value; FIELDS],
}

impl Operands<'_> {
    fn compare<E>(&self, relative: Option<Slots>) -> Result<Step, Error<E>> {
        let first = duration(self.first)?;
        let second = duration(self.second)?;
        let order = jillclimb_temporal_relative::compare(first, second, relative)
            .ok_or(ErrorKind::Range)?;
        Ok(Step::Result(match order {
            Ordering::Less => -1.,
            Ordering::Equal => 0.,
            Ordering::Greater => 1.,
        }))
    }
}

fn duration<E>(values: &[Value; FIELDS]) -> Result<Duration, Fault<E>> {
    let mut fields = [0.; FIELDS];
    for (out, value) in fields.iter_mut().zip(values) {
        let Value::Number(n) = *value else {
            return Err(Fault::InvalidState);
        };
        *out = n;
    }
    Duration::new(fields).ok_or(Fault::InvalidState)
}

pub fn begin<H>(heap: &mut Heap<H>, call: Call<'_>) -> Result<WorkStep<Resume>, Fault<H::Error>>
where
    H: HeapHost,
{
    if call.new_target.is_some() {
        return Ok(WorkStep::Run(CallStep::Complete(BuiltinStep::Error(
            ErrorKind::Type,
        ))));
    }
    let args = heap.suspend_getter([call.arg(0), call.arg(1), call.arg(2)])?;
    Ok(WorkStep::Prepare {
        slots: 2 * FIELDS,
        resume: Resume(Pending::Prepare(args)),
    })
}

pub async fn resume<H>(
    cx: &mut Context<'_, H>,
    registers: &mut [Value],
    next: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BigIntHost,
{
    let ([first, second], []) = registers.as_chunks_mut::<FIELDS>() else {
        return Err(Fault::InvalidState);
    };
    let mut operands = Operands { first, second };
    let (mut input, mut phase, mut read) = match next.0 {
        Pending::Prepare(args) => {
            let [left, right, options] = args.enter(cx.heap)?;
            if !matches!(result, Ok(Value::Undefined)) {
                return Err(Fault::InvalidState);
            }
            let input = match Input::new(cx, Class::Duration, left) {
                Ok(input) => input,
                Err(error) => return error.finish(),
            };
            // Conversion order matters. Use the unused second operand slots
            // until its fields are complete, without growing the VM frame.
            let [saved_right, saved_options, ..] = &mut *operands.second;
            *saved_right = right;
            *saved_options = options;
            (input, Phase::First, None)
        }
        Pending::Read(input, pending) => {
            let (pending, phase) = pending.split();
            let step = pin!(jillclimb_temporal_read::resume(cx, pending, result)).await?;
            (input, phase, Some(step))
        }
    };
    loop {
        let value = match read {
            Some(CallStep::Complete(BuiltinStep::Return(value))) => Some(value),
            Some(step) => {
                return Ok(
                    step.map_resume(|pending| Resume(Pending::Read(input, pending.with(phase))))
                );
            }
            None => None,
        };
        match phase.advance(cx, &mut input, &mut operands, value) {
            Ok(Step::Read(request)) => {
                read = Some(pin!(jillclimb_temporal_read::begin(cx, request)).await?)
            }
            Ok(Step::Result(v)) => {
                return Ok(CallStep::Complete(BuiltinStep::Return(Value::Number(v))));
            }
            Err(error) => return error.finish(),
        }
    }
}
