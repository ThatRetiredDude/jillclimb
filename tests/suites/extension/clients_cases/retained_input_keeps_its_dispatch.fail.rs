//@ check-fail
//@ diagnostic-span: 13..49
use jillclimb_extension::{ExtensionHost, HostCall, HostInput};

pub fn defer<H: ExtensionHost>(mut call: HostCall<'_, H>) {
    let Ok(input) = call.retain(HostInput::Receiver) else { return };
    let _ = jillclimb_host_roots::persist(input);
    //~^ ERROR E0308
}
