//@ check-fail
//@ diagnostic-span: 5..56
use jillclimb_extension::{BufferDetachment, ExtensionHost, HostCall, HostResult};
fn detach<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    HostResult::DetachArrayBuffer(BufferDetachment(()))
    //~^ ERROR E0423
}
