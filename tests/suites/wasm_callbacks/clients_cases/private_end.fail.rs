//@ check-fail
//@ diagnostic-span: 5..43
use willclimb_stack::Stack;
use willclimb_task::{Error, Host, Task};
pub async fn transfer<H: Host>(
    stack: &mut Stack<H>, task: &mut Task<'_, H>,
) -> Result<(), Error> {
    stack.end(task, stack.frame(task)?, 1).await
    //~^ ERROR E0624
}
