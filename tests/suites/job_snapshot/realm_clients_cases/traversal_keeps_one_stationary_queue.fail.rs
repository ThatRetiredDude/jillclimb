//@ check-fail
//@ diagnostic-span: 13..31
use jillclimb_jobs::{JobHost, OwnedJobs, Promise};

pub fn inspect<H: JobHost>(jobs: &mut OwnedJobs<H>, other: &mut OwnedJobs<H>, promise: Promise) {
    let mut queued = jobs.ready_jobs();
    let _ = queued.read(other);
    //~^ ERROR E0061
    let mut records = promise.dormant(jobs);
    let _ = records.read();
    core::mem::swap(jobs, other);
}
