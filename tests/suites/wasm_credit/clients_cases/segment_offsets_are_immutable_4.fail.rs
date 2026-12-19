//@ check-fail
//@ diagnostic-span: 13..30
use willclimb_task::{Host, Registry, Task};
pub fn access<H: Host>(host: &H, task: &Task<'_, H>) {
    let mut rows = Registry::new(host);
    let _ = rows.drop_segment(task, 0);
    let _ = rows.rows.edit(0);
    //~^ ERROR E0616
}
