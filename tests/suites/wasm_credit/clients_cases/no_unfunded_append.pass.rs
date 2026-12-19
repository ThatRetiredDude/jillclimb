//@ check-pass
use willclimb_task::{Host, List, Task};
pub fn add<H: Host>(rows: &mut List<H, u8>, task: &mut Task<'_, H>) {
    let _ = rows.insert_reserved(task, 0);
}
