//@ check-pass
use jillclimb_vm_call::AwaitReaction;
fn dispatch(first: AwaitReaction, second: AwaitReaction) -> AwaitReaction {
    let (_, sent) = second.into_parts();
    let _ = sent;
    return first;
}
