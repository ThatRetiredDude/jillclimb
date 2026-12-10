//! Exclusive storage for bytecode construction, import and retention.
#![no_std]

use core::error::Error;
use core::future::Future;
use core::pin::pin;

use jillclimb_policy::{Budget, Cancellation, Fault, Reservation};

/// Both views must refer to the same exclusively owned, stable bytes.
/// Dropping the buffer or a pending request must release its storage.
pub trait ImageHost: Sync {
    type Error: Error + Send + 'static;
    type BytecodeBuffer: AsRef<[u8]> + AsMut<[u8]> + Send + Sync;

    fn bytecode_buffer(
        &self,
        bytes: usize,
    ) -> impl Future<Output = Result<Self::BytecodeBuffer, Self::Error>> + Send;
}

/// Select the provider that owns the bytes, independently of verification.
pub trait ImageAccess: Cancellation {
    type CodeError: Error + Send + 'static;
    type BytecodeBuffer: AsRef<[u8]> + AsMut<[u8]> + Send + Sync;
    type Images: ImageHost<BytecodeBuffer = Self::BytecodeBuffer, Error: Into<Self::CodeError>>;

    fn image_provider(&self) -> &Self::Images;
}

impl<P: Cancellation + ImageHost> ImageAccess for P {
    type CodeError = P::Error;
    type BytecodeBuffer = P::BytecodeBuffer;
    type Images = P;

    fn image_provider(&self) -> &P {
        self
    }
}

/// Select the provider only after both memory and operation admission.
pub async fn reserve<'a, H>(
    host: &H,
    budget: &'a mut Budget,
    bytes: usize,
) -> Result<(H::BytecodeBuffer, Reservation<'a>), Fault<H::CodeError>>
where
    H: ImageAccess,
{
    pin!(budget.storage(host, bytes, || host.image_provider().bytecode_buffer(bytes)))
        .await
        .map_err(|fault| fault.map_host(Into::into))
}
