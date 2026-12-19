//@ check-fail
//@ diagnostic-span: 5..32
use jillclimb_vm_call::{MethodReply, NativeReply};
fn route(reply: MethodReply) -> NativeReply {
    NativeReply::Builtin(reply)
    //~^ ERROR E0308
}
