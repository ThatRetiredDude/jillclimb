//@ check-pass
use jillclimb_vm_call::{BuiltinCall, CallAction};
fn dispatch(call: BuiltinCall) -> CallAction {
    let _first = CallAction::InvokeBuiltin(call);
    _first
}
