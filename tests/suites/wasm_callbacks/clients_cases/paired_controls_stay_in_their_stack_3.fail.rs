//@ check-fail
//@ diagnostic-span: 13..40
use willclimb_stack::Stack;
pub fn retire<H: willclimb::Host>(a: &mut Stack<H>, b: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) {
    let _ = a.clear(task);
    let _ = b.frames.rewind(task, 0, 0);
    //~^ ERROR E0616
}
