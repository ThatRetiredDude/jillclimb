//@ check-fail
//@ diagnostic-span: 13..26
use willclimb_stack::Stack;
pub fn inspect<H: willclimb::Host>(s: &mut Stack<H>) {
    let _ = &mut s.labels;
    //~^ ERROR E0616
}
