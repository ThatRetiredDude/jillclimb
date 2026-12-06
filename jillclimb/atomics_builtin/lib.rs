//! ECMA-262 Atomics for a single, nonblocking agent with exclusive buffers.
#![no_std]
#![forbid(unsafe_code)]

use core::pin::pin;

use atomics::{Access, Address, Array, Mode, Modify};
use atomics_wait::{Notify, Outcome};
use bigint_store::BigIntHost;
use buffer_builtin::Failure;
use buffers::BufferHost;
use call::{BuiltinStep, Call, CallStep, ErrorKind};
use heap::HeapHost;
use intrinsic::AtomicsMethod as Method;
use policy::{Fault, Resource};
use primitive::Hint;
use value::Value;
use view_access::Views;

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Convert(primitive::Resume, Pending),
    Notify(Notify),
}

/// Record the original length and arguments, then revalidate the element
/// after the last observable argument conversion.
#[derive(Clone, Copy, Debug)]
enum Pending {
    Size,
    Index(Method, Array, [Value; 2]),
    Operand(Method, Access, Value),
    Count(Option<Address>),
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
                return Ok(step.map_resume(|primitive| Resume(Next::Convert(primitive, self))));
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
                Ok(Action::Wait(result)) => {
                    Ok(pin!(result.publish(state.host, state.budget, state.heap)).await?)
                }
                Ok(Action::Notify(None, _)) => Ok(Value::Number(0.0)),
                Ok(Action::Notify(Some(address), count)) => {
                    let next = Notify::new(state.heap, address, count)?;
                    let step = pin!(next.advance(state.host, state.budget, state.heap)).await?;
                    return Ok(step.map_resume(|next| Resume(Next::Notify(next))));
                }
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
                if method == Method::Notify {
                    // A non-shared receiver still converts count, but
                    // neither detachment nor shrinking requires a recheck.
                    let key = if array.shared() {
                        Some(access.address(state)?)
                    } else {
                        None
                    };
                    if matches!(operand, Value::Undefined) {
                        return Ok(Action::Notify(key, u32::MAX));
                    }
                    return Ok(Action::Convert(Self::Count(key), operand));
                }
                Ok(Action::Convert(
                    Self::Operand(method, access, extra),
                    operand,
                ))
            }
            Self::Count(key) => {
                let count = state.inputs().integer(value)?.max(0);
                // The append-only heap cannot contain more than u32::MAX promises.
                Ok(Action::Notify(
                    key,
                    u32::try_from(count).unwrap_or(u32::MAX),
                ))
            }
            Self::Operand(method, access, extra) => {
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
                    return Ok(Action::Wait(Outcome::NotEqual));
                }
                if timeout <= 0.0 {
                    return Ok(Action::Wait(Outcome::TimedOut));
                }
                if timeout.is_finite() {
                    // TODO(anp) support positive deadlines when the embedder
                    // can explicitly schedule and snapshot their timers.
                    return Err(Fault::Unsupported.into());
                }
                Ok(Action::Wait(Outcome::Pending(access.address(state)?)))
            }
        }
    }
}

enum Action {
    Convert(Pending, Value),
    Modify(Access, Modify),
    Store(Access, Value),
    Wait(Outcome),
    Notify(Option<Address>, u32),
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
    let (primitive, pending) = match resume.0 {
        Next::Convert(primitive, pending) => (primitive, pending),
        Next::Notify(next) => {
            state.budget.charge(state.host, Resource::Fuel, 1)?;
            if !matches!(result, Ok(Value::Undefined)) {
                return Err(Fault::InvalidState);
            }
            let step = pin!(next.advance(state.host, state.budget, state.heap)).await?;
            return Ok(step.map_resume(|next| Resume(Next::Notify(next))));
        }
    };
    let step = pin!(primitive::resume(
        state.host,
        state.budget,
        state.heap,
        primitive,
        result
    ))
    .await?;
    pin!(pending.advance(state, step)).await
}
