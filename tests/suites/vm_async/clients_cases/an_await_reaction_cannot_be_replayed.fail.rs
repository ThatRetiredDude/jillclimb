//@ check-fail
//@ diagnostic-span: 28..48
use jillclimb_vm_call::{Async, AwaitReaction};
fn dispatch(first: AwaitReaction, second: AwaitReaction) -> (Async, Async) {
    (Async::Resume(first), Async::Resume(first))
    //~^ ERROR E0382
}
