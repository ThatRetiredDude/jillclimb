//@ check-fail
//@ diagnostic-span: 5..49
use jillclimb_jobs::{JobHost, OwnedJobs};
pub fn use_queues<H: JobHost>(first: &mut OwnedJobs<H>, second: &mut OwnedJobs<H>) {
    core::mem::swap(&mut first.0, &mut second.0);
    //~^ ERROR E0616
    //~| ERROR E0616
    if let Ok(mut guard) = first.capture() {
        let _ = guard.jobs().ready();
    }
}
