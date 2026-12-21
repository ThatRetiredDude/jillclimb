//@ check-pass
use jillclimb_jobs::QueuedReaction;
use jillclimb_value::ObjectId;

pub fn copy(receipt: &mut QueuedReaction, promise: &mut ObjectId) {
    *promise = receipt.promise();
}
