//@ check-fail
//@ diagnostic-span: 32..47
use jillclimb_extension::{ExtensionHost, HostCall, HostInput};
pub fn keep<H: ExtensionHost>(mut call: HostCall<'_, H>) {
    let _ = call.handle(HostInput::Callee);
    let _ = call.retain(HostInput::Argument(0));
    let Ok(key) = call.persist(call.receiver()) else { return };
    //~^ ERROR E0308
    let _ = call.return_root(key);
}
