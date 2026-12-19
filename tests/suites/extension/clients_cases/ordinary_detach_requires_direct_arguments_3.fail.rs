//@ check-fail
//@ diagnostic-span: 5..62
use jillclimb_extension::{BufferDetachment, ExtensionHost, HostCall, HostResult};
fn detach<H: ExtensionHost>(call: HostCall<'_, H>) -> HostResult<'_,H> {
    let _ = call.detach_mirror(0); call.detach_array_buffer()
    //~^ ERROR E0382
}
