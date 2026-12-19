//@ check-fail
//@ diagnostic-span: 19..57
use jillclimb_heap::{HeapHost, JobLinks};
use jillclimb_jobs::{JobHost, Promise, Restore};
use jillclimb_value::ObjectId;
pub fn relink<H: HeapHost + JobHost>(links: &mut JobLinks<'_, H>, staged: &Restore<'_, H>, promise: Promise, other: ObjectId) {
    let _ = links.update_promise(staged, other, promise);
    //~^ ERROR E0061
}
