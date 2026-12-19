//@ check-fail
//@ diagnostic-span: 18..44
use willclimb_task::{DataSegment, Host, Registry, Task};
pub fn access<H: Host>(rows: &mut Registry<H, DataSegment>, task: &Task<'_, H>) {
    let _ = rows.dropped(task, 0);
    let _ = rows.read().unwrap()[0].dropped;
    //~^ ERROR E0616
}
