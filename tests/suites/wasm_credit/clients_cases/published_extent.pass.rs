//@ check-pass
use willclimb_task::{Block, Host, Task};
pub async fn write<H: Host>(b: &mut Block<H, u8>, task: &mut Task<'_, H>) {
    let _ = b.grow(task, 1, 0).await;
}
