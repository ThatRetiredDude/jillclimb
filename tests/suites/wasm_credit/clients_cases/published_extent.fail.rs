//@ check-fail
//@ diagnostic-span: 13..37
use willclimb_task::{Block, Host, Task};
pub async fn write<H: Host>(b: &mut Block<H, u8>, task: &mut Task<'_, H>) {
    let _ = b.reserve(task, 1).await;
    //~^ ERROR E0599
}
