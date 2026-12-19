//@ check-fail
//@ diagnostic-span: 13..44
use willclimb_task::{Host, Registry, Task, ElementSegment};
pub fn access<H: Host>(rows: &mut Registry<H, ElementSegment>, task: &mut Task<'_, H>, row: ElementSegment) {
    let _ = rows.insert_reserved(task, row);
    //~^ ERROR E0599
}
