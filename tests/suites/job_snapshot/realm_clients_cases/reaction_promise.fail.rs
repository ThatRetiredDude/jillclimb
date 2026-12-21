//@ check-fail
//@ diagnostic-span: 5..31
use jillclimb_jobs::QueuedReaction;
use jillclimb_value::ObjectId;

pub fn copy(receipt: &mut QueuedReaction, promise: &mut ObjectId) {
    receipt.promise = *promise;
    //~^ ERROR E0616
}
