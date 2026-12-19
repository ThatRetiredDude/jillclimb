//@ check-fail
//@ diagnostic-span: 5..49
use jillclimb_vm_call::{BuiltinCall, CallAction};
fn dispatch(call: BuiltinCall) -> CallAction {
    CallAction::InvokeBuiltin(BuiltinCall(call))
    //~^ ERROR E0423
}
