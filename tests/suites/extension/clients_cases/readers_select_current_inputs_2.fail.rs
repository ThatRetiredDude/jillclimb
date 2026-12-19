//@ check-fail
//@ diagnostic-span: 25..58
use jillclimb_extension::{ExtensionHost, HostCall, HostInput};
fn read<H: ExtensionHost>(call: HostCall<'_, H>) {
    let _ = call.string(HostInput::Argument(0));
    let _ = call.bigint(jillclimb_value::BigIntId::new(0));
    //~^ ERROR E0308
}
