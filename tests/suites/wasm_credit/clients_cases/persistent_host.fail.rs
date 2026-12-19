//@ check-fail
//@ diagnostic-span: 5..22
use willclimb_task::{Host, Task};
pub fn check<'h, H: Host>(task: &mut Task<'h, H>, host: &'h H) {
    task.host = host;
    //~^ ERROR E0616
}
