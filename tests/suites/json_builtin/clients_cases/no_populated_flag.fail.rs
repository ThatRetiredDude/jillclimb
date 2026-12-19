//@ check-fail
//@ diagnostic-span: 5..29
use jillclimb_json_output::Frame;
pub fn mark(frame: &mut Frame) {
    frame.populated = false;
    //~^ ERROR E0609
}
