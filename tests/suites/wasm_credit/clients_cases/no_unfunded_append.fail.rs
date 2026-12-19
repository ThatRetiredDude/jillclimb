//@ check-fail
//@ diagnostic-span: 13..24
use willclimb_task::{Host, List, Task};
pub fn add<H: Host>(rows: &mut List<H, u8>, task: &mut Task<'_, H>) {
    let _ = rows.put(0);
    //~^ ERROR E0599
}
