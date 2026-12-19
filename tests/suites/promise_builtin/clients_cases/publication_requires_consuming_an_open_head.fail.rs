//@ check-fail
//@ diagnostic-span: 5..9
use jillclimb_promise_elements::{OpenHead, ClosedGroup};
pub fn publish(head: OpenHead) -> ClosedGroup {
    head
    //~^ ERROR E0308
}
