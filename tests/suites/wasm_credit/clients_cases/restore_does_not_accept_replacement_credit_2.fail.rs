//@ check-fail
//@ diagnostic-span: 13..28
use willclimb_task::{Host, Task};
pub fn publish<H: Host>(task: &mut Task<'_, H>) -> Option<()> {
    let _ = task.release(1);
    //~^ ERROR E0599
    task.end_restore()
}
