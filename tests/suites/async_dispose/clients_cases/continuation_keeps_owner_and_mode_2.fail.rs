//@ check-fail
//@ diagnostic-span: 5..41
use jillclimb_disposal::{Action, Method};
use jillclimb_heap::{ResourceCursor, ResourceRoot};
pub fn resume(mut cursor: ResourceCursor<Action>, root: ResourceRoot<Action>)
    -> ResourceCursor<Method> { cursor }
    //~^ ERROR E0308
