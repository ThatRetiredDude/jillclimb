//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall, HostInput};

pub fn defer<H: ExtensionHost>(mut call: HostCall<'_, H>) {
    let Ok(input) = call.retain(HostInput::Receiver) else { return };
    let _ = input.persist();
}
