//@ check-fail
//@ diagnostic-span: 13..26
use willclimb_stack::Stack;
use willclimb_task::{Host, Task};
pub fn inspect<H: Host>(stack: &Stack<H>, task: &Task<'_, H>) {
    let _ = stack.frame();
    //~^ ERROR E0061
}
