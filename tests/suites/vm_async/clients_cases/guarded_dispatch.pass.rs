//@ check-pass
use jillclimb_vm_call::AwaitReaction;
fn select(reaction: AwaitReaction) {
    let _ = reaction.into_parts();
}
