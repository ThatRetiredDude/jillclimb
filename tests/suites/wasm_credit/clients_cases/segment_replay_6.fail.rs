//@ check-fail
//@ diagnostic-span: 13..44
use willclimb_task::{Host, Registry, Task, ElementCell};
pub fn access<H: Host>(rows: &mut Registry<H, ElementCell>, task: &mut Task<'_, H>, row: ElementCell) {
    let _ = rows.insert_reserved(task, row);
    //~^ ERROR E0599
}
