//@ check-fail
//@ diagnostic-span: 13..24
use willclimb_task::{Host, Registry, Task, DataSegment};
pub fn access<H: Host>(rows: &mut Registry<H, DataSegment>, task: &mut Task<'_, H>, row: DataSegment) {
    let _ = rows.get(0);
    //~^ ERROR E0599
}
