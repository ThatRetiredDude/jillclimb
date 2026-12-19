//@ check-pass
use jillclimb_json_output::Frame;
pub fn mark(frame: &mut Frame) {
    let _ = frame.array();
}
