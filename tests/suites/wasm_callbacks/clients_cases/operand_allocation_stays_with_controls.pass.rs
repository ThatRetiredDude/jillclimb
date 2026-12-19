//@ check-pass
use willclimb_stack::Stack;
use willclimb_task::Host;
pub fn edit<H: Host>(a: &mut Stack<H>, b: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) {
    let _ = a.values_mut().truncate(task, b.values().count());
}
