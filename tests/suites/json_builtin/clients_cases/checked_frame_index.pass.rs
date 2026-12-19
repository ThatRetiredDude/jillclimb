//@ check-pass
use jillclimb_json_output::{FrameIndex, Walk};
pub fn parent(walk: &mut Walk, index: usize) {
    walk.parent = FrameIndex::new(index);
}
