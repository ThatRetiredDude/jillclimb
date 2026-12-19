//@ check-fail
//@ diagnostic-span: 13..39
use willclimb_task::{Host, List, Task};
pub async fn grow<H: Host>(list: &mut List<H, u8>, task: &mut Task<'_, H>) {
    let _ = list.push_restore_scratch(task, 0).await;
    //~^ ERROR E0599
}
