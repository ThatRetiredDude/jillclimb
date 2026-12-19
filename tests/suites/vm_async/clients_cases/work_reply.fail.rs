//@ check-fail
//@ diagnostic-span: 5..31
use jillclimb_vm_call::{GuestWorkReply, NativeReply};
fn route(reply: GuestWorkReply) -> NativeReply {
    NativeReply::Method(reply)
    //~^ ERROR E0308
}
