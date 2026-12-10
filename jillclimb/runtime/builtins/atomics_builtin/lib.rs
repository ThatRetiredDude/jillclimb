//! ECMA-262 Atomics on isolated and explicitly shared data blocks.
#![no_std]

use core::pin::pin;

use jillclimb_atomics::{Access, Address, Array, Mode, Modify};
use jillclimb_atomics_wait::{Context, Notify, Outcome};
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffer_builtin::Failure;
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_clock::ClockHost;
use jillclimb_heap::HeapHost;
use jillclimb_intrinsic::AtomicsMethod as Method;
use jillclimb_policy::{Fault, Host};
use jillclimb_primitive::Hint;
use jillclimb_shared_wait::Agent;
use jillclimb_value::Value;
use jillclimb_view_access::Views;

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(Next);

#[derive(Clone, Copy, Debug)]
enum Next {
    Convert(jillclimb_primitive::Resume, Pending),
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
    Timeout(Access, u64, WaitKind),
}

impl Pending {
    async fn advance<H>(
        mut self,
        state: &mut Views<'_, H>,
        mut step: CallStep<jillclimb_primitive::Resume>,
        agent: Option<&Agent<'_>>,
    ) -> Result<CallStep<Resume>, Fault<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost + ClockHost<<H as Host>::Error>,
    {
        loop {
            let CallStep::Complete(BuiltinStep::Return(value)) = step else {
                return Ok(step.map_resume(|primitive| Resume(Next::Convert(primitive, self))));
            };
            let outcome = match self.select(state, value) {
                Ok(Action::Convert(next, operand)) => {
                    self = next;
                    step = pin!(jillclimb_primitive::begin(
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
                Ok(Action::Wait(kind, result)) => {
                    let mut cx = context(state, agent);
                    let value = match kind {
                        WaitKind::Sync => pin!(result.sleep(&mut cx)).await,
                        WaitKind::Async => pin!(result.publish(&mut cx)).await,
                    };
                    return value.map(|v| CallStep::Complete(BuiltinStep::Return(v)));
                }
                Ok(Action::Notify(None, _)) => Ok(Value::Number(0.0)),
                Ok(Action::Notify(Some(address), count)) => {
                    let mut cx = context(state, agent);
                    let next = pin!(Notify::select(&mut cx, address, count)).await?;
                    let step = pin!(next.advance(&mut cx)).await?;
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
                // Shared integer accesses use lock-free atomic words.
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
                // The heap and cluster each address at most u32::MAX waiters.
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
                        let kind = if method == Method::WaitAsync {
                            WaitKind::Async
                        } else {
                            WaitKind::Sync
                        };
                        let pending = Self::Timeout(access, bits, kind);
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
            Self::Timeout(access, expected, kind) => kind.compare(state, access, expected, value),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum WaitKind {
    Sync,
    Async,
}

impl WaitKind {
    fn compare<H>(
        self,
        state: &mut Views<'_, H>,
        access: Access,
        expected: u64,
        value: Value,
    ) -> Result<Action, Failure<H::Error>>
    where
        H: HeapHost + BufferHost + BigIntHost,
    {
        let timeout = state.inputs().number(value)?;
        // AgentCanSuspend is tested after every argument effect,
        // even if the comparison will fail or the timeout is zero.
        if matches!(self, Self::Sync) && !state.host.can_suspend() {
            return Err(Failure::Guest(ErrorKind::Type));
        }
        let outcome = if access.matches(state, expected)? {
            Outcome::equal(access.address(state)?, access.width(), expected, timeout)
        } else {
            Outcome::NotEqual
        };
        Ok(Action::Wait(self, outcome))
    }
}

enum Action {
    Convert(Pending, Value),
    Modify(Access, Modify),
    Store(Access, Value),
    Wait(WaitKind, Outcome),
    Notify(Option<Address>, u32),
    Return(Value),
}

pub async fn begin<H>(
    state: &mut Views<'_, H>,
    agent: Option<&Agent<'_>>,
    method: Method,
    call: Call<'_>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost + ClockHost<<H as Host>::Error>,
{
    state.budget.charge_fuel(state.host, 1).await?;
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
    let step = pin!(jillclimb_primitive::begin(
        state.host,
        state.budget,
        state.heap,
        value,
        Hint::Number
    ))
    .await?;
    pin!(pending.advance(state, step, agent)).await
}

pub async fn resume<H>(
    state: &mut Views<'_, H>,
    agent: Option<&Agent<'_>>,
    resume: Resume,
    result: Result<Value, Value>,
) -> Result<CallStep<Resume>, Fault<H::Error>>
where
    H: HeapHost + BufferHost + BigIntHost + ClockHost<<H as Host>::Error>,
{
    let (primitive, pending) = match resume.0 {
        Next::Convert(primitive, pending) => (primitive, pending),
        Next::Notify(next) => {
            state.budget.charge_fuel(state.host, 1).await?;
            if !matches!(result, Ok(Value::Undefined)) {
                return Err(Fault::InvalidState);
            }
            let step = pin!(next.advance(&mut context(state, agent))).await?;
            return Ok(step.map_resume(|next| Resume(Next::Notify(next))));
        }
    };
    let step = pin!(jillclimb_primitive::resume(
        state.host,
        state.budget,
        state.heap,
        primitive,
        result
    ))
    .await?;
    pin!(pending.advance(state, step, agent)).await
}

const fn context<'a, H>(state: &'a mut Views<'_, H>, agent: Option<&'a Agent<'a>>) -> Context<'a, H>
where
    H: HeapHost + BufferHost + BigIntHost,
{
    Context {
        host: state.host,
        budget: state.budget,
        heap: state.heap,
        buffers: state.buffers,
        agent,
    }
}
