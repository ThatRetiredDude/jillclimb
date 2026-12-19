//@ check-fail
//@ diagnostic-span: 13..37
use willclimb_stack::Stack;
pub fn retire<H: willclimb::Host>(a: &mut Stack<H>, b: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) {
    let _ = a.labels.retire(task, 0);
    //~^ ERROR E0616
    let _ = b.clear(task);
}
