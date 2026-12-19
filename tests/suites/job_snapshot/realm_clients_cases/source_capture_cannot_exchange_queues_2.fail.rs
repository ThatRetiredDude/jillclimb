//@ check-fail
//@ diagnostic-span: 9..39
use jillclimb_jobs::{JobHost, OwnedJobs};
pub fn use_queues<H: JobHost>(first: &mut OwnedJobs<H>, second: &mut OwnedJobs<H>) {
    core::mem::swap(first, second);
    if let Ok(mut guard) = first.capture() {
        let _ = guard.jobs().capture();
        //~^ ERROR E0599
    }
}
