#![no_std]
#![forbid(unsafe_code)]

use core::error::Error;
use core::future::Future;

/// The host chooses how to store each kind of guest data.
/// Failed or cancelled requests must release any partial reservation.
pub trait Runtime {
    type BytecodeBuffer: AsRef<[u8]> + AsMut<[u8]>;
    type JsObject;
    type AllocationError: Error;

    /// Provide exclusive storage for at least `bytes` of encoded instructions.
    /// Both slice views must expose the same storage. A cached program can
    /// outlive the realm that requested the buffer.
    fn bytecode_buffer(
        &self,
        bytes: usize,
    ) -> impl Future<Output = Result<Self::BytecodeBuffer, Self::AllocationError>>;

    /// Reserve a fresh object slot and return its host-defined handle.
    /// The host must not reuse a slot while its handle is live.
    fn allocate_js_object(
        &self,
    ) -> impl Future<Output = Result<Self::JsObject, Self::AllocationError>>;
}

pub const fn run(_runtime: &impl Runtime, _input: &[u8]) -> &'static str {
    "hello world"
}
