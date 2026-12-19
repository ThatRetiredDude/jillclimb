//@ check-fail
//@ diagnostic-span: 21..51
use jillclimb_jobs::{JobHost, Promise, PromiseEdit, Restore};
pub fn relink<H: JobHost, K>(restore: &Restore<'_, H>, edit: PromiseEdit<'_, K>,
                             detached: &mut Promise, linked: Promise) {
    let _ = restore.relink(detached, linked, None);
    //~^ ERROR E0308
}
