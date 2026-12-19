//@ check-pass
use jillclimb_jobs::{JobHost, Promise, PromiseEdit, Restore};
pub fn relink<H: JobHost, K>(restore: &Restore<'_, H>, edit: PromiseEdit<'_, K>,
                             detached: &mut Promise, linked: Promise) {
    let _ = restore.relink(edit, linked, None);
}
