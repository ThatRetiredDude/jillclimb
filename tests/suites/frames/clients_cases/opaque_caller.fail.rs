//@ check-fail
//@ diagnostic-span: 5..47
use jillclimb_frames::Frame;
pub fn move_caller(to: &mut Frame<u32>, from: Frame<u32>) {
    let _link = from.0.unwrap().0; *to = from;
    //~^ ERROR E0616
}
