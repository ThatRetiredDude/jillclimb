//@ check-fail
//@ diagnostic-span: 18..28
use willclimb_task::{DataSegment, Host, Registry, Task};
pub fn access<H: Host>(rows: &mut Registry<H, DataSegment>, task: &Task<'_, H>) {
    let _ = rows.dropped(0);
    //~^ ERROR E0061
    let _ = rows.drop_data(task, 0);
}
