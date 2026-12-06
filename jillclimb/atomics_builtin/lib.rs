//! ECMA-262 Atomics for a single, nonblocking agent with exclusive buffers.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use atomics::{Access, Array, Mode, Modify};
use bigint_store::BigIntHost;
use buffer_builtin::Failure;
use buffers::BufferHost;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::{HeapHost, ObjectKind};
use intrinsic::{AtomicsMethod as Method, Intrinsic};
use policy::{Fault, Resource};
use primitive::Hint;
use property::Descriptor;
use value::{PropertyKey, Value};
use view_access::Views;

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume {
    primitive: primitive::Resume,
    pending: Pending,
}

/// Record the original length and arguments, then revalidate the element
/// after the last observable argument conversion.
#[derive(Clone, Copy, Debug)]
enum Pending {
    Size,
    Index(Method, Array, [Value; 2]),
    Operand(Method, Access, Value),
    Replacement(Access, u64),
    Timeout(Access, u64, bool),
}

impl Pending {
    async fn advance<H>(
        mut self,
        state: &mut Views<'_, H>,
        mut step: CallStep<primitive::Resume>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|primitive| Resume {
                    primitive,
                    pending: self,
                }));
            };
            let outcome = match self.select(state, value) {
                Ok(Action::Convert(next, operand)) => {
                    self = next;
                    step = pin!(primitive::begin(
                        state.host,
                        state.budget,
                        state.heap,
                        operand,
                        Hint::Number
                    ))
                    .await?;
                    continue;
                }
                Ok(Action::Store(access, value)) => pin!(access.store(state, value)).await,
                Ok(Action::Modify(access, modify)) => pin!(access.modify(state, modify)).await,
                Ok(Action::WaitResult(message)) => Ok(pin!(immediate(state, message)).await?),
                Ok(Action::Return(value)) => Ok(value),
                Err(error) => Err(error),
            };
            return Ok(CallStep::Complete(match outcome {
                Ok(value) => BuiltinStep::Return(value),
                Err(error) => error.completion()?,
            }));
        }
    }

    fn select<H>(self, state: &mut Views<'_, H>, value: Value) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        match self {
            Self::Size => {
                let size = state.inputs().integer(value)?;
                // Access to an exclusive block never acquires another lock.
                Ok(Action::Return(Value::Boolean(matches!(
                    size,
                    1 | 2 | 4 | 8
                ))))
            }
            Self::Index(method, array, [operand, extra]) => {
                let index = state.inputs().index(value)?;
                let access = array.at(index).ok_or(Failure::Guest(ErrorKind::Range))?;
                if method == Method::Load {
                    return Ok(Action::Modify(access, Modify::Load));
                }
                Ok(Action::Convert(
                    Self::Operand(method, access, extra),
                    operand,
                ))
            }
            Self::Operand(method, access, extra) => {
                if method == Method::Notify {
                    // There are no waiters. Count conversion is still observable,
                    // including for non-shared buffers. Notify never rechecks bounds.
                    if !matches!(value, Value::Undefined) {
                        state.inputs().integer(value)?;
                    }
                    return Ok(Action::Return(Value::Number(0.0)));
                }
                if method == Method::Store {
                    return Ok(Action::Store(access, value));
                }
                let bits = access.operand(state, value)?;
                let op = match method {
                    Method::Add => Modify::Add(bits),
                    Method::And => Modify::And(bits),
                    Method::CompareExchange => {
                        return Ok(Action::Convert(Self::Replacement(access, bits), extra));
                    }
                    Method::Exchange => Modify::Exchange(bits),
                    Method::Or => Modify::Or(bits),
                    Method::Sub => Modify::Sub(bits),
                    Method::Xor => Modify::Xor(bits),
                    Method::Wait | Method::WaitAsync => {
                        let pending = Self::Timeout(access, bits, method == Method::WaitAsync);
                        return Ok(Action::Convert(pending, extra));
                    }
                    Method::Pause
                    | Method::IsLockFree
                    | Method::Load
                    | Method::Notify
                    | Method::Store => return Err(Fault::InvalidState.into()),
                };
                Ok(Action::Modify(access, op))
            }
            Self::Replacement(access, expected) => {
                let replacement = access.operand(state, value)?;
                Ok(Action::Modify(
                    access,
                    Modify::CompareExchange {
                        expected,
                        replacement,
                    },
                ))
            }
            Self::Timeout(access, expected, asynchronous) => {
                let timeout = state.inputs().number(value)?;
                if !asynchronous {
                    // AgentCanSuspend is false, even for a zero timeout.
                    return Err(Failure::Guest(ErrorKind::Type));
                }
                if !access.matches(state, expected)? {
                    return Ok(Action::WaitResult("not-equal"));
                }
                if timeout <= 0.0 {
                    return Ok(Action::WaitResult("timed-out"));
                }
                // TODO(anp) enqueue suspended waiters when the embedder
                // can schedule and snapshot notifications and deadlines.
                Err(Fault::Unsupported.into())
            }
        }
    }
}

enum Action {
    Convert(Pending, Value),
    Modify(Access, Modify),
    Store(Access, Value),
    WaitResult(&'static str),
    Return(Value),
}

pub async fn begin<H>(
    state: &mut Views<'_, H>,
    method: Method,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    state.budget.charge(state.host, Resource::Fuel, 1)?;
    if call.new_target.is_some() {
        return Ok(TYPE);
    }
    if method == Method::Pause {
        core::hint::spin_loop();
        return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
    }
    let (pending, value) = if method == Method::IsLockFree {
        (Pending::Size, call.arg(0))
    } else {
        let wait = matches!(method, Method::Wait | Method::WaitAsync);
        let mode = if wait || method == Method::Notify {
            Mode::Waitable
        } else if method == Method::Load {
            Mode::Read
        } else {
            Mode::Write
        };
        let array = match Array::validate(state, call.arg(0), mode) {
            Ok(array) => array,
            Err(error) => return Ok(CallStep::Complete(error.completion()?)),
        };
        if wait && !array.shared() {
            return Ok(TYPE);
        }
        (
            Pending::Index(method, array, [call.arg(2), call.arg(3)]),
            call.arg(1),
        )
    };
    let step = pin!(primitive::begin(
        state.host,
        state.budget,
        state.heap,
        value,
        Hint::Number
    ))
    .await?;
    pin!(pending.advance(state, step)).await
}

pub async fn resume<H>(
    state: &mut Views<'_, H>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let step = pin!(primitive::resume(
        state.host,
        state.budget,
        state.heap,
        resume.primitive,
        result
    ))
    .await?;
    pin!(resume.pending.advance(state, step)).await
}

async fn immediate<H>(state: &mut Views<'_, H>, message: &str) -> Result<Value, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    let host = state.host;
    let budget = &mut *state.budget;
    // Object, three strings and two data properties.
    let units = message.len().checked_add(10).ok_or(Fault::Overflow)?;
    pin!(state.heap.reserve(host, budget, 6, units)).await?;
    let mut batch = state.heap.batch();
    let prototype = batch.intrinsic(Intrinsic::ObjectPrototype)?;
    let object = batch.create_object(host, budget, ObjectKind::Ordinary, Some(prototype))?;
    let value = Value::String(batch.intern_str(host, budget, message)?);
    for (name, data) in [("async", Value::Boolean(false)), ("value", value)] {
        let key = PropertyKey::String(batch.intern_str(host, budget, name)?);
        if !batch.define(host, budget, object, key, Descriptor::data(data).into())? {
            return Err(Fault::InvalidState);
        }
    }
    budget.check(host)?;
    batch.commit();
    Ok(Value::Object(object))
}
