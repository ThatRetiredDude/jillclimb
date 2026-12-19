//@ check-fail
//@ diagnostic-span: 5..36
use jillclimb_vm_call::{BuiltinCall, CallAction};
fn dispatch(call: BuiltinCall) -> CallAction {
    let _first = CallAction::InvokeBuiltin(call);
    CallAction::InvokeBuiltin(call)
    //~^ ERROR E0382
}
