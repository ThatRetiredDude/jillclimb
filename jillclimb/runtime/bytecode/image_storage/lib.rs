//! Exclusive storage for bytecode construction, import and retention.
#![no_std]

use core::error::Error;
use core::future::Future;
use core::pin::pin;

use climb_byte_location::Location;
use jillclimb_policy::{Budget, Cancellation, Fault, Reservation, Stop};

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

/// Read-only storage bound to the metadata produced from its checked view.
/// The host must preserve the contents at the verified location.
pub struct Published<B, M> {
    buffer: B,
    metadata: M,
    location: Location,
}

impl<B: AsRef<[u8]>, M> Published<B, M> {
    /// Keep the buffer in place (its bytes may be inline) through verification
    /// or copying and the final address and length comparison. The callback
    /// returns an immutable borrow of the prepared bytes alongside the result.
    pub async fn prepare<E, X>(
        host: &impl Cancellation,
        budget: &mut Budget,
        mut buffer: B,
        prepare: impl for<'a> AsyncFnOnce(&'a mut [u8], &mut Budget) -> Result<(&'a [u8], M), E>,
    ) -> Result<Self, E>
    where
        B: AsMut<[u8]>,
        E: From<Fault<X>>,
    {
        let (payload, metadata) = pin!(prepare(buffer.as_mut(), budget)).await?;
        let checked = core::ptr::from_ref(payload);
        let readable = buffer.as_ref();
        budget.poll(host).map_err(Stop::fault)?;
        if !core::ptr::eq(checked, readable) {
            return Err(Fault::Capacity.into());
        }
        let location = Location::of(&buffer, readable);
        Ok(Self {
            buffer,
            metadata,
            location,
        })
    }

    pub const fn metadata(&self) -> &M {
        &self.metadata
    }

    /// Keep the verified location and length together on every loan.
    pub fn read(&self) -> Option<&[u8]> {
        let bytes = self.buffer.as_ref();
        (Location::of(&self.buffer, bytes) == self.location).then_some(bytes)
    }

    pub fn borrowed(&self) -> Option<Published<&[u8], M>>
    where
        M: Copy,
    {
        let buffer = self.read()?;
        Some(Published {
            buffer,
            metadata: self.metadata,
            location: Location::of(&buffer, buffer),
        })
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
