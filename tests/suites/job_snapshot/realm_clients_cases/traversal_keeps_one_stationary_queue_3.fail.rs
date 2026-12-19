//@ check-fail
//@ diagnostic-span: 5..58
use jillclimb_jobs::{JobHost, OwnedJobs, Promise};

pub fn inspect<H: JobHost>(jobs: &mut OwnedJobs<H>, other: &mut OwnedJobs<H>, promise: Promise) {
    let mut queued = jobs.ready_jobs();
    let _ = queued.read();
    let mut records = promise.dormant(jobs);
    core::mem::swap(jobs, other); let _ = records.read();
    //~^ ERROR E0502
    core::mem::swap(jobs, other);
}
