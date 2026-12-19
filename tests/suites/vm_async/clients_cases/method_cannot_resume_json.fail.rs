//@ check-fail
//@ diagnostic-span: 5..29
use jillclimb_vm_call::{MethodReply, NativeReply};
fn route(reply: MethodReply) -> NativeReply {
    NativeReply::Json(reply)
    //~^ ERROR E0308
}
