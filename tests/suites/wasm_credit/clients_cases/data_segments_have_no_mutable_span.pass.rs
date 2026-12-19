//@ check-pass
use willclimb_task::{DataSegment, Host, Registry, Task};
pub fn access<H: Host>(rows: &mut Registry<H, DataSegment>, task: &Task<'_, H>) {
    let _ = rows.dropped(task, 0);
    let _ = rows.drop_data(task, 0);
}
