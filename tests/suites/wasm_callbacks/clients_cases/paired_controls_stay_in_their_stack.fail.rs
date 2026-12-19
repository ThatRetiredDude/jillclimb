//@ check-fail
//@ diagnostic-span: 13..22
use willclimb_stack::Stack;
pub fn retire<H: willclimb::Host>(a: &mut Stack<H>, b: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) {
    let _ = a.clear();
    //~^ ERROR E0061
    let _ = b.clear(task);
}
