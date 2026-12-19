//@ check-fail
//@ diagnostic-span: 5..34
use willclimb_task::{Host, Task};
pub fn publish<H: Host>(task: &mut Task<'_, H>) -> Option<()> {
    let _ = task.policy();
    task.begin_restore(0, 0).ok()
    //~^ ERROR E0599
}
