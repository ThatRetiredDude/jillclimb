//@ check-pass
use willclimb_stack::Stack;
pub fn inspect<H: willclimb::Host>() {
    let _ = Stack::<H>::frame;
}
