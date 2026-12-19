//@ check-pass
use jillclimb_frames::Frame;
pub fn move_caller(to: &mut Frame<u32>, from: Frame<u32>) {
    *to = from;
}
