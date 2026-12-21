//@ check-fail
//@ diagnostic-span: 13..36
use jillclimb_vm_call::AwaitReaction;
fn select(reaction: AwaitReaction) {
    let _ = reaction.into_parts().0;
    //~^ ERROR E0609
}
