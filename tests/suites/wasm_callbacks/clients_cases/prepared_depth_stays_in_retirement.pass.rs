//@ check-pass
use willclimb::{Error, Host};
use willclimb_stack::Stack;
pub fn reset<H: Host>(stack: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) -> Result<(), Error> {
    stack.values_mut().truncate(task, 0)
}
