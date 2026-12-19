//@ check-fail
//@ diagnostic-span: 13..24
use willclimb_task::{Host, Registry, Task, ElementCell};
pub fn access<H: Host>(rows: &mut Registry<H, ElementCell>, task: &mut Task<'_, H>, row: ElementCell) {
    let _ = rows.get(0);
    //~^ ERROR E0599
}
