//@ check-fail
//@ diagnostic-span: 13..52
use jillclimb_jobs::{Import, JobHost, Jobs, Promise};
use jillclimb_policy::Budget;
pub fn enqueue<H: JobHost<RequestOwner=()>>(jobs: &mut Jobs<H>, host: &H, budget: &mut Budget,
                            owner: &mut Promise, other: Import) {
    let _ = jobs.import(host, budget, owner, other);
    //~^ ERROR E0599
}
