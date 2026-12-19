//@ check-fail
//@ diagnostic-span: 20..30
use jillclimb_json_output::{Frame, FrameIndex};
pub fn child(parent: Frame, slot: FrameIndex, child: &mut Frame) {
    child.parent = Some(slot);
    //~^ ERROR E0308
}
