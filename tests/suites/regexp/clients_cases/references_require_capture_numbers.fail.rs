//@ check-fail
//@ diagnostic-span: 11..21
use jillclimb_regexp::{CaptureNumber, Flags, Node};
pub fn reference(group: CaptureNumber) -> Node {
    Node::Backref(0, Flags::default())
    //~^ ERROR E0308
}
