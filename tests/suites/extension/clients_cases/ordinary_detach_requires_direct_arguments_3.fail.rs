//@ check-fail
//@ diagnostic-span: 5..67
use jillclimb_extension::{BufferDetachment, ExtensionHost, HostCall, HostResult};
fn detach<H: ExtensionHost>(call: HostCall<'_, H>, key: jillclimb_extension::MirrorKey) -> HostResult<'_,H> {
    let _ = call.detach_mirror(0, key); call.detach_array_buffer()
    //~^ ERROR E0382
}
