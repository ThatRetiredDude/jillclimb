//@ check-fail
//@ diagnostic-span: 31..61
use jillclimb_disposal::{Action, Method};
use jillclimb_heap::{ResourceCursor, ResourceRoot};
pub fn resume(mut cursor: ResourceCursor<Action>, root: ResourceRoot<Action>)
    -> ResourceCursor<Action> { cursor.root = root; cursor }
    //~^ ERROR E0616
