//@ check-pass
use jillclimb_jobs::{QueuedReaction, Reactions};

pub fn copy(receipt: &mut QueuedReaction, reactions: &mut Reactions) {
    *reactions = receipt.reactions();
}
