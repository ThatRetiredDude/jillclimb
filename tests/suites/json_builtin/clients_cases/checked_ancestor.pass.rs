//@ check-pass
use jillclimb_json_output::{Frame, FrameIndex};
pub fn child(parent: Frame, slot: FrameIndex, child: &mut Frame) {
    child.parent = parent.at(slot);
}
