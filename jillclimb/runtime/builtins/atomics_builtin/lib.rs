//! ECMA-262 Atomics on isolated and explicitly shared data blocks.
#![no_std]

use core::pin::pin;

use jillclimb_atomics::{Access, Address, Array, Modify, NotifyArray, Read, Wait, Write};
use jillclimb_atomics_wait::{Context, Notify, Outcome};
use jillclimb_bigint_store::BigIntHost;
use jillclimb_buffer_builtin::{Failure, suspend};
use jillclimb_buffers::BufferHost;
use jillclimb_call::{BuiltinStep, Call, CallStep, ErrorKind};
use jillclimb_clock::ClockHost;
use jillclimb_heap::{HeapHost, PendingGetter};
use jillclimb_intrinsic::AtomicsMethod as Method;
use jillclimb_policy::{Fault, Host};
use jillclimb_primitive::Hint;
use jillclimb_shared_wait::Agent;
use jillclimb_value::Value;
use jillclimb_view_access::{PendingElement, Views};

const TYPE: CallStep<Resume> = CallStep::Complete(BuiltinStep::Error(ErrorKind::Type));

#[derive(Clone, Copy, Debug)]
pub struct Resume(PendingGetter<Next>);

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
    Load(Array<Read>),
    Write(Array<Write>, Update, Value),
    Wait(Array<Wait>, WaitKind, [Value; 2]),
    Notify(NotifyArray, Value),
    Operand(Update, Access<Write>),
    Expected(WaitKind, Access<Wait>, Value),
    Count(Option<Address>),
    Replacement(Access<Write>, u64),
    Timeout(Access<Wait>, u64, WaitKind),
}

impl Pending {
    const fn target(&self) -> Option<&PendingElement> {
        match self {
            Self::Load(array) => Some(array.target()),
            Self::Write(array, ..) => Some(array.target()),
            Self::Wait(array, ..) | Self::Notify(NotifyArray::Shared(array), _) => {
                Some(array.target())
            }
            Self::Operand(_, access) | Self::Replacement(access, _) => Some(access.target()),
            Self::Expected(_, access, _) | Self::Timeout(access, ..) => Some(access.target()),
            Self::Size | Self::Notify(NotifyArray::Private(_), _) | Self::Count(_) => None,
        }
    }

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
                return suspend(
                    state.heap,
                    step.map_resume(|primitive| Next::Convert(primitive, self)),
                    Resume,
                );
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
                Ok(Action::Load(access)) => pin!(access.load(state)).await,
                Ok(Action::Store(access, value)) => pin!(access.store(state, value)).await,
                Ok(Action::Modify(access, modify)) => pin!(access.modify(state, modify)).await,
                Ok(Action::Wait(kind, result)) => {
                    let mut cx = context(state, agent);
                    let result = match kind {
                        WaitKind::Sync => pin!(result.sleep(&mut cx)).await,
                        WaitKind::Async => pin!(result.publish(&mut cx)).await,
                    };
                    return result.map(CallStep::Complete);
                }
                Ok(Action::Notify(None, _)) => Ok(Value::Number(0.0)),
                Ok(Action::Notify(Some(address), count)) => {
                    let mut cx = context(state, agent);
                    let next = pin!(Notify::select(&mut cx, address, count)).await?;
                    let step = pin!(next.advance(&mut cx)).await?;
                    return suspend(state.heap, step.map_resume(Next::Notify), Resume);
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
            Self::Load(array) => {
                let index = state.inputs().index(value)?;
                Ok(Action::Load(
                    array.at(index).ok_or(Failure::Guest(ErrorKind::Range))?,
                ))
            }
            Self::Write(array, update, operand) => {
                let index = state.inputs().index(value)?;
                let access = array.at(index).ok_or(Failure::Guest(ErrorKind::Range))?;
                Ok(Action::Convert(Self::Operand(update, access), operand))
            }
            Self::Wait(array, kind, [expected, timeout]) => {
                let index = state.inputs().index(value)?;
                let access = array.at(index).ok_or(Failure::Guest(ErrorKind::Range))?;
                Ok(Action::Convert(
                    Self::Expected(kind, access, timeout),
                    expected,
                ))
            }
            Self::Notify(array, count) => {
                let index = state.inputs().index(value)?;
                // A private receiver still converts count, but neither
                // detachment nor shrinking requires a recheck.
                let key = match array {
                    NotifyArray::Shared(array) => Some(
                        array
                            .at(index)
                            .ok_or(Failure::Guest(ErrorKind::Range))?
                            .address(state)?,
                    ),
                    NotifyArray::Private(array) => {
                        if !array.contains(index) {
                            return Err(Failure::Guest(ErrorKind::Range));
                        }
                        None
                    }
                };
                if matches!(count, Value::Undefined) {
                    return Ok(Action::Notify(key, u32::MAX));
                }
                Ok(Action::Convert(Self::Count(key), count))
            }
            Self::Count(key) => {
                let count = state.inputs().integer(value)?.max(0);
                // The heap and cluster each address at most u32::MAX waiters.
                Ok(Action::Notify(
                    key,
                    u32::try_from(count).unwrap_or(u32::MAX),
                ))
            }
            Self::Operand(update, access) => {
                let op = match update {
                    Update::Store => return Ok(Action::Store(access, value)),
                    Update::CompareExchange(extra) => {
                        let bits = access.operand(state, value)?;
                        return Ok(Action::Convert(Self::Replacement(access, bits), extra));
                    }
                    Update::Add => Modify::Add(access.operand(state, value)?),
                    Update::And => Modify::And(access.operand(state, value)?),
                    Update::Exchange => Modify::Exchange(access.operand(state, value)?),
                    Update::Or => Modify::Or(access.operand(state, value)?),
                    Update::Sub => Modify::Sub(access.operand(state, value)?),
                    Update::Xor => Modify::Xor(access.operand(state, value)?),
                };
                Ok(Action::Modify(access, op))
            }
            Self::Expected(kind, access, timeout) => {
                let bits = access.operand(state, value)?;
                Ok(Action::Convert(Self::Timeout(access, bits, kind), timeout))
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
enum Update {
    Store,
    CompareExchange(Value),
    Add,
    And,
    Exchange,
    Or,
    Sub,
    Xor,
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
        access: Access<Wait>,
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
            Outcome::equal(access.address(state)?, expected, timeout)
        } else {
            Outcome::NotEqual
        };
        Ok(Action::Wait(self, outcome))
    }
}

enum Action {
    Convert(Pending, Value),
    Load(Access<Read>),
    Modify(Access<Write>, Modify),
    Store(Access<Write>, Value),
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
    let receiver = call.arg(0);
    let operand = call.arg(2);
    let mut write =
        |update| Array::write(state, receiver).map(|array| Pending::Write(array, update, operand));
    let pending = match method {
        Method::Pause => {
            core::hint::spin_loop();
            return Ok(CallStep::Complete(BuiltinStep::Return(Value::Undefined)));
        }
        Method::IsLockFree => Ok(Pending::Size),
        Method::Load => Array::read(state, receiver).map(Pending::Load),
        Method::Notify => {
            Array::notify(state, receiver).map(|array| Pending::Notify(array, operand))
        }
        Method::Wait | Method::WaitAsync => {
            let kind = if method == Method::Wait {
                WaitKind::Sync
            } else {
                WaitKind::Async
            };
            Array::wait(state, receiver)
                .map(|array| Pending::Wait(array, kind, [operand, call.arg(3)]))
        }
        Method::CompareExchange => write(Update::CompareExchange(call.arg(3))),
        Method::Store => write(Update::Store),
        Method::Add => write(Update::Add),
        Method::And => write(Update::And),
        Method::Exchange => write(Update::Exchange),
        Method::Or => write(Update::Or),
        Method::Sub => write(Update::Sub),
        Method::Xor => write(Update::Xor),
    };
    let pending = match pending {
        Ok(next) => next,
        Err(error) => return Ok(CallStep::Complete(error.completion()?)),
    };
    let value = if matches!(pending, Pending::Size) {
        receiver
    } else {
        call.arg(1)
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
    let next = resume.0.enter(state.heap)?;
    state.heap.check_buffers(state.buffers)?;
    let (primitive, pending) = match next {
        Next::Convert(primitive, pending) => (primitive, pending),
        Next::Notify(next) => {
            state.budget.charge_fuel(state.host, 1).await?;
            if !matches!(result, Ok(Value::Undefined)) {
                return Err(Fault::InvalidState);
            }
            let step = pin!(next.advance(&mut context(state, agent))).await?;
            return suspend(state.heap, step.map_resume(Next::Notify), Resume);
        }
    };
    // Check the saved operand before accepting either a value or an abrupt
    // completion. Neither reply can identify the table by its local IDs.
    if let Some(target) = pending.target() {
        target.enter(state)?;
    }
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
