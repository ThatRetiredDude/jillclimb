//@ check-pass
use jillclimb_vm_call::{MethodReply, NativeReply};
fn route(reply: MethodReply) -> NativeReply {
    NativeReply::Method(reply)
}
