//! Explicit entropy for Math.random. No generator or seed lives in guest state.
#![no_std]

use core::error::Error;
use core::future::{Future, ready};
use core::marker::PhantomData;
use core::pin::pin;

use jillclimb_policy::{Budget, Cancellation, Capability, Fault, Resource, Stop};

/// Supply uniform bits. Return `None` to deny a request, or an error if
/// the granted service failed. No clock or storage services are required.
pub trait Entropy: Sync {
    type Error: Error + Send + 'static;

    fn random_bits(&self) -> impl Future<Output = Result<Option<u64>, Self::Error>> + Send;
}

/// Borrow the running instance's provider without performing a request.
/// Preserve its typed failure when converting to E.
pub trait EntropyHost<E>: Sync {
    type Entropy: Entropy<Error: Into<E>>;

    fn entropy(&self) -> &Self::Entropy;
}

/// A zero-sized provider for instances that never grant entropy.
pub struct NoEntropy<E>(PhantomData<fn() -> E>);

impl<E> NoEntropy<E> {
    pub const DENIED: Self = Self(PhantomData);
}

impl<E: Error + Send + 'static> Entropy for NoEntropy<E> {
    type Error = E;

    fn random_bits(&self) -> impl Future<Output = Result<Option<u64>, E>> + Send {
        ready(Ok(None))
    }
}

/// Admit the operation before selecting the provider. Map local errors only
/// after the request has finished and released its reservation.
pub async fn random<H, E>(host: &H, budget: &mut Budget) -> Result<f64, Fault<E>>
where
    H: Cancellation + EntropyHost<E>,
    E: Error + Send + 'static,
{
    budget.spend(host, Resource::Fuel, 1).map_err(Stop::fault)?;
    let bits = pin!(budget.host_call(host, || host.entropy().random_bits()))
        .await
        .map_err(|fault| fault.map_host(Into::into))?
        .ok_or(Fault::MissingCapability(Capability::Random))?;
    // Scaling the upper 53 bits by 2^-53 cannot round the result to 1.
    let integer = jillclimb_binary::from_int64((bits >> 11).cast_signed());
    Ok(integer * (f64::EPSILON * 0.5))
}
