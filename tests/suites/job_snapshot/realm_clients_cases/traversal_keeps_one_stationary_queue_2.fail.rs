//@ check-fail
//@ diagnostic-span: 5..57
use jillclimb_jobs::{JobHost, OwnedJobs, Promise};

pub fn inspect<H: JobHost>(jobs: &mut OwnedJobs<H>, other: &mut OwnedJobs<H>, promise: Promise) {
    let mut queued = jobs.ready_jobs();
    core::mem::swap(jobs, other); let _ = queued.read();
    //~^ ERROR E0502
    let mut records = promise.dormant(jobs);
    let _ = records.read();
    core::mem::swap(jobs, other);
}
