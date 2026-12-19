//@ check-fail
//@ diagnostic-span: 19..30
use jillclimb_json_output::{FrameIndex, Walk};
pub fn parent(walk: &mut Walk, index: usize) {
    walk.parent = Some(index);
    //~^ ERROR E0308
}
