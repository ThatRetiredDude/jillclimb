//@ check-fail
//@ diagnostic-span: 5..65
use jillclimb_extension::{BufferDetachment, ExtensionHost, HostCall, HostResult};
fn detach<H: ExtensionHost>(call: HostCall<'_, H>, key: jillclimb_extension::MirrorKey) -> HostResult<'_,H> {
    HostResult::DetachArrayBuffer { key: Some(call.receiver()) }
    //~^ ERROR E0559
}
