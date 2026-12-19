//@ check-fail
//@ diagnostic-span: 18..33
use willclimb_task::{Host, Registry, Task};
pub fn access<H: Host>(host: &H, task: &Task<'_, H>) {
    let mut rows = Registry::new(host);
    let _ = rows.drop_segment(0);
    //~^ ERROR E0061
    let _ = rows.read();
}
