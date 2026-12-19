//@ check-fail
//@ diagnostic-span: 13..29
use willclimb_task::{Host, Task};
pub fn publish<H: Host>(task: &mut Task<'_, H>) -> Option<()> {
    let _ = &mut task.policy;
    //~^ ERROR E0616
    task.end_restore()
}
