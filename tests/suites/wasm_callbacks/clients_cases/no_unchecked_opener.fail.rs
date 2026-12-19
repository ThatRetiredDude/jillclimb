//@ check-fail
//@ diagnostic-span: 13..30
use willclimb_stack::Stack;
pub fn inspect<H: willclimb::Host>() {
    let _ = Stack::<H>::block;
    //~^ ERROR E0624
}
