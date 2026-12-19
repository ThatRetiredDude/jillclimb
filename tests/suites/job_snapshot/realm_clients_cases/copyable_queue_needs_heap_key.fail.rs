//@ check-fail
//@ diagnostic-span: 13..74
use jillclimb_heap::RequestOwner;
use jillclimb_jobs::{JobHost, Jobs, Requests};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
#[derive(Copy, Clone)]
pub struct Key;
impl jillclimb_jobs::StoredRequestKey for Key {}
pub fn cut<H:JobHost<RequestOwner=RequestOwner>>(jobs:&mut Jobs<H>,host:&H,
        budget:&mut Budget,id:ObjectId) {
    let _ = jobs.pop_request(host, budget, id, &mut Requests::owned(Key));
    //~^ ERROR E0277
}
