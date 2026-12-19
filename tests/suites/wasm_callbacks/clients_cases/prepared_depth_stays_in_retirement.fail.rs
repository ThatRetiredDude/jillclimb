//@ check-fail
//@ diagnostic-span: 5..81
use willclimb::{Error, Host};
use willclimb_stack::Stack;
pub fn reset<H: Host>(stack: &mut Stack<H>, task: &willclimb_task::Task<'_, H>) -> Result<(), Error> {
    let commit = stack.values_mut().prepare_truncate(task, 0)?; commit(); Ok(())
    //~^ ERROR E0624
}
