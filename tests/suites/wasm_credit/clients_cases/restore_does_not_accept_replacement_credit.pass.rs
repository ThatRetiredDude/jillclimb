//@ check-pass
use willclimb_task::{Host, Task};
pub fn publish<H: Host>(task: &mut Task<'_, H>) -> Option<()> {
    let _ = task.policy();
    task.end_restore()
}
