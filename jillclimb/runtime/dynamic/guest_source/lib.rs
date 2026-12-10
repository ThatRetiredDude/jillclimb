//! Guest source storage, independent of compilation and its permission.
#![no_std]

use core::error::Error;
use core::future::Future;
use core::pin::pin;

use jillclimb_policy::{Budget, Cancellation, Fault, Reservation};

/// Temporary bytes for a guest script, eval or a function constructor.
/// Both views must expose the same exclusive bytes of exactly the
/// requested length. Drop releases the buffer or pending request.
pub trait DynamicHost: Sync {
    type Error: Error + Send + 'static;
    type SourceBuffer: AsRef<[u8]> + AsMut<[u8]> + Send;

    fn source_buffer(
        &self,
        bytes: usize,
    ) -> impl Future<Output = Result<Self::SourceBuffer, Self::Error>> + Send;
}

/// Select temporary source storage independently of the code image.
pub trait SourceAccess: Cancellation {
    type SourceError: Error + Send + 'static;
    type Sources: DynamicHost<Error: Into<Self::SourceError>>;

    fn source_provider(&self) -> &Self::Sources;
}

impl<P: Cancellation + DynamicHost> SourceAccess for P {
    type SourceError = P::Error;
    type Sources = P;

    fn source_provider(&self) -> &P {
        self
    }
}

/// Admit storage and the host request before selecting a provider.
pub async fn reserve<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    bytes: usize,
) -> Result<(<H::Sources as DynamicHost>::SourceBuffer, Reservation<'a>), Fault<H::SourceError>>
where
    H: SourceAccess,
{
    pin!(budget.storage(host, bytes, || host.source_provider().source_buffer(bytes)))
        .await
        .map_err(|fault| fault.map_host(Into::into))
}
