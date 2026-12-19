//@ check-pass
use jillclimb_vm_call::{Async, AwaitReaction};
fn dispatch(first: AwaitReaction, second: AwaitReaction) -> (Async, Async) {
    (Async::Resume(first), Async::Resume(second))
}
