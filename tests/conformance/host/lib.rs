//! An isolated embedding with fallible storage and no external services.
#![forbid(unsafe_code)]

use std::collections::TryReserveError;
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Poll, Waker};

use jillclimb_interpreter::{Host, Limit, Policy, Resource};

pub use jillclimb_local_storage::{RealmSlot, implement_storage, storage};

/// A host for bounded, deterministic tests. Its storage requests complete
/// immediately and each allocation is owned exclusively by the interpreter.
pub struct Local;

impl Host for Local {
    type Error = TryReserveError;

    fn allow_string_compilation(&self) -> bool {
        true
    }

    fn cancelled(&self) -> bool {
        false
    }
}

impl jillclimb_interpreter::ExtensionHost for Local {}

implement_storage!(Local);

/// Let public suites finish long-running assertions while keeping the default
/// memory, compilation and other limits. Bazel bounds test duration.
pub fn conformance_policy() -> Policy {
    let mut policy = Policy::default();
    policy.set(Resource::Fuel, Limit::Unlimited);
    policy
}

/// Drive a computation whose host services promise immediate completion.
///
/// # Panics
/// Panics if the immediate-completion contract is violated.
pub fn run<F>(future: F) -> F::Output
where
    F: Future,
{
    let mut future = pin!(future);
    match future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
    {
        Poll::Ready(output) => output,
        Poll::Pending => panic!("unexpected suspension with local host"),
    }
}
