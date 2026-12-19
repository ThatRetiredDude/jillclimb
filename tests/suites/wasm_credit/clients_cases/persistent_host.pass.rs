//@ check-pass
use willclimb_task::{Host, Task};
pub fn check<'h, H: Host>(task: &mut Task<'h, H>, host: &'h H) {
    let _ = core::ptr::eq(task.host(), host);
}
