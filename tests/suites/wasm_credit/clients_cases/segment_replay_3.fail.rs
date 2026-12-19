//@ check-fail
//@ diagnostic-span: 13..24
use willclimb_task::{Host, Registry, Task, ElementSegment};
pub fn access<H: Host>(rows: &mut Registry<H, ElementSegment>, task: &mut Task<'_, H>, row: ElementSegment) {
    let _ = rows.get(0);
    //~^ ERROR E0599
}
