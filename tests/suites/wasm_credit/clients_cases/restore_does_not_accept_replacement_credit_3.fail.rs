//@ check-fail
//@ diagnostic-span: 5..24
use willclimb_task::{Host, Task};
pub fn publish<H: Host>(task: &mut Task<'_, H>) -> Option<()> {
    let _ = task.policy();
    task.end_restore(0)
    //~^ ERROR E0061
}
