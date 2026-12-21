//@ check-fail
//@ diagnostic-span: 5..35
use jillclimb_jobs::{QueuedReaction, Reactions};

pub fn copy(receipt: &mut QueuedReaction, reactions: &mut Reactions) {
    receipt.reactions = *reactions;
    //~^ ERROR E0616
}
