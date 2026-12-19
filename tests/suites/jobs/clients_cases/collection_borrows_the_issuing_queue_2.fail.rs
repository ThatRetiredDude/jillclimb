//@ check-fail
//@ diagnostic-span: 5..64
use jillclimb_gc::Gc;
use jillclimb_jobs::{JobHost, OwnedJobs};
use jillclimb_policy::Budget;
pub fn collect<H: JobHost>(jobs: &mut OwnedJobs<H>, gc: &mut Gc<'_>, b: &mut Budget) {
    let trace = jobs.gc_roots(gc).unwrap();
    let _ = trace.compact(gc, b); let _ = trace.compact(gc, b);
    //~^ ERROR E0382
}
