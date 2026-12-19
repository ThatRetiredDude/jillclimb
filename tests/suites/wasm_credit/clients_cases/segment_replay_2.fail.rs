//@ check-fail
//@ diagnostic-span: 13..44
use willclimb_task::{Host, Registry, Task, DataSegment};
pub fn access<H: Host>(rows: &mut Registry<H, DataSegment>, task: &mut Task<'_, H>, row: DataSegment) {
    let _ = rows.insert_reserved(task, row);
    //~^ ERROR E0599
}
