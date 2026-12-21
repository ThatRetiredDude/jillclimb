//@ check-pass
use jillclimb_jobs::{JobContext, QueuedReaction};

pub fn copy(receipt: &mut QueuedReaction, context: &mut JobContext) {
    *context = receipt.context();
}
