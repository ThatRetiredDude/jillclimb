//@ check-pass
use jillclimb_jobs::{Import, JobHost, Jobs, Promise};
use jillclimb_policy::Budget;
pub fn enqueue<H: JobHost<RequestOwner=()>>(jobs: &mut Jobs<H>, host: &H, budget: &mut Budget,
                            owner: &mut Promise, other: Import) {
    let _ = owner.edit().import(jobs, host, budget, other.referrer, other.name);
}
