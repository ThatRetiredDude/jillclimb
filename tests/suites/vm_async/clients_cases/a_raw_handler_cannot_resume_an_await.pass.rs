//@ check-pass
use jillclimb_vm_call::{Async, AwaitReaction};
fn dispatch(reaction: AwaitReaction) -> Async {
    Async::Resume(reaction)
}
