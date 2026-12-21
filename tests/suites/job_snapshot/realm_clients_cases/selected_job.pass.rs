//@ check-pass
use jillclimb_jobs::{Job, SelectedHead};

pub fn copy(receipt: &mut SelectedHead, job: &mut Job) {
    *job = receipt.job();
}
