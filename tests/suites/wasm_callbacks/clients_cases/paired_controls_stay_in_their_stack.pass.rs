//@ check-pass
use willclimb_stack::Stack;
pub fn retire<H: willclimb::Host>(a: &mut Stack<H>, b: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) {
    let _ = a.clear(task);
    let _ = b.clear(task);
}
