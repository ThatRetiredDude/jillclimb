//@ check-fail
//@ diagnostic-span: 5..31
use jillclimb_jobs::{JobContext, QueuedReaction};

pub fn copy(receipt: &mut QueuedReaction, context: &mut JobContext) {
    receipt.context = *context;
    //~^ ERROR E0616
}
