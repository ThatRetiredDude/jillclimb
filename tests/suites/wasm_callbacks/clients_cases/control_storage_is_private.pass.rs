//@ check-pass
use willclimb_stack::Stack;
pub fn inspect<H: willclimb::Host>(s: &mut Stack<H>) {
    let _ = s.frame_count();
}
