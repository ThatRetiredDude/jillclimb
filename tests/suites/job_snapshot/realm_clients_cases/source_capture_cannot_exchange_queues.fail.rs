//@ check-fail
//@ diagnostic-span: 9..46
use jillclimb_jobs::{JobHost, OwnedJobs};
pub fn use_queues<H: JobHost>(first: &mut OwnedJobs<H>, second: &mut OwnedJobs<H>) {
    core::mem::swap(first, second);
    if let Ok(mut guard) = first.capture() {
        core::mem::swap(guard.jobs(), second);
        //~^ ERROR E0277
    }
}
