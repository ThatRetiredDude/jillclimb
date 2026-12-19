//@ check-pass
use jillclimb_regexp::{CaptureNumber, Flags, Node};
pub fn reference(group: CaptureNumber) -> Node {
    Node::Backref(group, Flags::default())
}
