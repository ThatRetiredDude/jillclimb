//@ check-pass
use jillclimb_extension::{ExtensionHost, HostCall, HostInput};
fn read<H: ExtensionHost>(call: HostCall<'_, H>) {
    let _ = call.string(HostInput::Argument(0));
    let _ = call.bigint(HostInput::Receiver);
}
