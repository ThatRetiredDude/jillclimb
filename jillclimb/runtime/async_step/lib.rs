//! Native operations that can both call a guest function and await a value.
#![no_std]

use jillclimb_call::CallStep;
use jillclimb_policy::Fault;
use jillclimb_promise_objects::{AsyncOutput, DisposalOutput};
use jillclimb_value::Value;

/// Await applies to guest values only. Terminal failures never enter
/// a guest continuation.
#[derive(Debug)]
pub enum AsyncStep<R: Copy> {
    Run(CallStep<R>),
    Await(Value, R),
    /// Only settlement of the result remains. There is no native resume point.
    AwaitDisposal(Value, DisposalOutput),
    Settle(AsyncOutput, Result<Value, Value>),
}

impl<R: Copy> AsyncStep<R> {
    pub const fn synchronous<E>(self) -> Result<CallStep<R>, Fault<E>> {
        match self {
            Self::Run(step) => Ok(step),
            Self::Await(..) | Self::AwaitDisposal(..) | Self::Settle(..) => {
                Err(Fault::InvalidState)
            }
        }
    }

    /// Preserve the callback or await while adding the caller's state.
    pub fn map_resume<T>(self, map: impl FnOnce(R) -> T) -> AsyncStep<T>
    where
        T: Copy,
    {
        match self {
            Self::Run(step) => AsyncStep::Run(step.map_resume(map)),
            Self::Await(value, next) => AsyncStep::Await(value, map(next)),
            Self::AwaitDisposal(value, output) => AsyncStep::AwaitDisposal(value, output),
            Self::Settle(owner, result) => AsyncStep::Settle(owner, result),
        }
    }
}
