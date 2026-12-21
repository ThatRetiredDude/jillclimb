//@ check-fail
//@ diagnostic-span: 17..30
fn inspect(job: jillclimb_jobs::Job) {
    let _ = job.prepare_issue();
    //~^ ERROR E0599
}
