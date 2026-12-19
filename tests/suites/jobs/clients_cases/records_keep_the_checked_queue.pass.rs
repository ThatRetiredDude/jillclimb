//@ check-pass
use jillclimb_jobs::{JobHost, Records};
pub fn exchange<'a, H: JobHost>(a: &mut Records<'a,H>, b: &mut Records<'a,H>) {
    core::mem::swap(a, b);
}
