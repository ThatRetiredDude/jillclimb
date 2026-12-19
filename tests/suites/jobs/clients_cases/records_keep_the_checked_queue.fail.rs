//@ check-fail
//@ diagnostic-span: 16..50
use jillclimb_jobs::{JobHost, Records};
pub fn exchange<'a, H: JobHost>(a: &mut Records<'a,H>, b: &mut Records<'a,H>) {
    core::mem::swap(&mut a.cursor, &mut b.cursor);
    //~^ ERROR E0616
    //~| ERROR E0616
}
