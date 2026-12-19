//@ check-fail
//@ diagnostic-span: 5..41
use jillclimb_promise_elements::{OpenHead, ClosedGroup};
pub fn publish(head: OpenHead) -> ClosedGroup {
    let _ = head.close(); head.close().1
    //~^ ERROR E0382
}
