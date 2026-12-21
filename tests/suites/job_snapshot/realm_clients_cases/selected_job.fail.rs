//@ check-fail
//@ diagnostic-span: 5..23
use jillclimb_jobs::{Job, SelectedHead};

pub fn copy(receipt: &mut SelectedHead, job: &mut Job) {
    receipt.job = *job;
    //~^ ERROR E0616
}
