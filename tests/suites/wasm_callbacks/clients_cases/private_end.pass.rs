//@ check-pass
use willclimb_stack::Stack;
use willclimb_task::{Error, Host, Task};
pub async fn transfer<H: Host>(
    stack: &mut Stack<H>, task: &mut Task<'_, H>,
) -> Result<(), Error> {
    stack.branch(task, 0).await
}
