//@ check-fail
//@ diagnostic-span: 13..66
use jillclimb_heap::PendingRequests;
use jillclimb_jobs::{JobHost, Jobs};
use jillclimb_policy::Budget;
use jillclimb_value::ObjectId;
pub fn read<H:JobHost>(jobs:&mut Jobs<H>, _host:&H, _budget:&mut Budget,
                owner:ObjectId, queue:PendingRequests) {
    let _ = jobs.pop_request(_host, _budget, owner, &mut {queue});
    //~^ ERROR E0308
}
