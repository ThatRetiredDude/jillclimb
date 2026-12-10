//! Temporary worklists for reachability and lexical depth checks.
#![no_std]

use core::error::Error;
use core::future::Future;
use core::pin::pin;

use jillclimb_flow::VerificationSlot;
use jillclimb_policy::{Budget, Cancellation, Fault, Reservation};

/// Both views must expose the same exclusively owned, initialized slots.
/// Dropping the worklist or a pending request must release its storage.
pub trait VerificationHost: Sync {
    type Error: Error + Send + 'static;
    type VerificationSlots: AsRef<[VerificationSlot]> + AsMut<[VerificationSlot]> + Send;

    fn verification_slots(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::VerificationSlots, Self::Error>> + Send;
}

/// The verifier can skip this provider when every instruction preserves depth zero.
pub trait VerificationAccess: Cancellation {
    type VerificationError: Error + Send + 'static;
    type Verification: VerificationHost<Error: Into<Self::VerificationError>>;

    fn verification_provider(&self) -> &Self::Verification;
}

impl<P: Cancellation + VerificationHost> VerificationAccess for P {
    type VerificationError = P::Error;
    type Verification = P;

    fn verification_provider(&self) -> &P {
        self
    }
}

pub type Slots<H> =
    <<H as VerificationAccess>::Verification as VerificationHost>::VerificationSlots;

/// Select the provider only after both memory and operation admission.
pub async fn reserve<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    count: usize,
) -> Result<(Slots<H>, Reservation<'a>), Fault<H::VerificationError>>
where
    H: VerificationAccess,
{
    pin!(budget.storage(host, count, || {
        host.verification_provider().verification_slots(count)
    }))
    .await
    .map_err(|fault| fault.map_host(Into::into))
}
