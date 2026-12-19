//@ check-pass
use jillclimb_vm_call::{GuestWorkReply, NativeReply};
fn route(reply: GuestWorkReply) -> NativeReply {
    NativeReply::Work(reply)
}
