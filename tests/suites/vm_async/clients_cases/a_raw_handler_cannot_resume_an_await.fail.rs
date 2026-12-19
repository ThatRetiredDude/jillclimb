//@ check-fail
//@ diagnostic-span: 5..41
use jillclimb_vm_call::{Async, AwaitReaction};
fn dispatch(reaction: AwaitReaction) -> Async {
    Async::Resume(reaction.into_parts())
    //~^ ERROR E0308
}
