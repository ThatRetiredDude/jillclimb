//! Optional instance clock shared by date, formatting and timed wait operations.
#![no_std]

use core::error::Error;
use core::future::{Future, ready};
use core::marker::PhantomData;
use core::pin::pin;

use jillclimb_date::Time;
use jillclimb_policy::{Budget, Cancellation, Capability, Fault};

/// Return UTC milliseconds since the Unix epoch. `None` denies a request.
pub trait Clock: Sync {
    type Error: Error + Send + 'static;

    fn utc_millis(&self) -> impl Future<Output = Result<Option<i64>, Self::Error>> + Send;
}

/// Borrow the instance's clock without reading it. Preserve the typed
/// clock failure when converting to E.
pub trait ClockHost<E>: Sync {
    type Clock: Clock<Error: Into<E>>;

    fn clock(&self) -> &Self::Clock;
}

/// Instances can deny every clock request without storing any clock state.
pub struct NoClock<E>(PhantomData<fn() -> E>);

impl<E> NoClock<E> {
    pub const DENIED: Self = Self(PhantomData);
}

impl<E: Error + Send + 'static> Clock for NoClock<E> {
    type Error = E;

    fn utc_millis(&self) -> impl Future<Output = Result<Option<i64>, E>> + Send {
        ready(Ok(None))
    }
}

/// Check admission and cancellation on every read, including after restore.
/// Reject host times outside the ECMAScript time value range.
pub async fn now<H, E>(host: &H, budget: &mut Budget) -> Result<Time, Fault<E>>
where
    H: Cancellation + ClockHost<E>,
    E: Error + Send + 'static,
{
    let value = pin!(budget.host_call(host, || host.clock().utc_millis()))
        .await
        .map_err(|fault| fault.map_host(Into::into))?
        .ok_or(Fault::MissingCapability(Capability::Clock))?;
    Time::from_millis(value).ok_or(Fault::InvalidState)
}
