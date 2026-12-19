//@ check-pass
use willclimb::Host;
use willclimb_stack::Stack;
use willclimb_task::Task;
pub async fn restart<H: Host>(stack: &mut Stack<H>, task: &mut Task<'_, H>) {
    let room = stack.values_mut().truncate_with_room(task, 0, 1);
    let _ = room.await;
}
