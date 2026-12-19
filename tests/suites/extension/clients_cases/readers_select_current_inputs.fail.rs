//@ check-fail
//@ diagnostic-span: 25..58
use jillclimb_extension::{ExtensionHost, HostCall, HostInput};
fn read<H: ExtensionHost>(call: HostCall<'_, H>) {
    let _ = call.string(jillclimb_value::StringId::new(0));
    //~^ ERROR E0308
    let _ = call.bigint(HostInput::Receiver);
}
