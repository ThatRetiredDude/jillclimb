//@ check-fail
//@ diagnostic-span: 18..39
use jillclimb_extension::{ExtensionHost, HostCall, HostInput};
pub fn keep<H: ExtensionHost>(mut call: HostCall<'_, H>) {
    let _ = call.handle(HostInput::Callee);
    let _ = call.retain(HostInput::Argument(0));
    let Ok(key) = call.persist(HostInput::Receiver) else { return };
    let _ = call.return_root(key.id());
    //~^ ERROR E0308
}
