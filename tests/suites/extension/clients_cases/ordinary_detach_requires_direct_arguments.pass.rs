//@ check-pass
use jillclimb_extension::{BufferDetachment, ExtensionHost, HostCall, HostResult};
fn detach<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    call.detach_array_buffer()
}
