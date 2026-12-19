//@ check-fail
//@ diagnostic-span: 19..42
use jillclimb_heap::{HeapHost, JobLinks};
use jillclimb_jobs::{JobHost, Promise, Restore};
use jillclimb_value::ObjectId;
pub fn relink<H: HeapHost + JobHost>(links: &mut JobLinks<'_, H>, staged: &Restore<'_, H>, promise: Promise, other: ObjectId) {
    let _ = links.update_promise(promise);
    //~^ ERROR E0061
}
