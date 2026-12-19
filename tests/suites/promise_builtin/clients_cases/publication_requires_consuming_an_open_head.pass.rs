//@ check-pass
use jillclimb_promise_elements::{OpenHead, ClosedGroup};
pub fn publish(head: OpenHead) -> ClosedGroup {
    head.close().1
}
