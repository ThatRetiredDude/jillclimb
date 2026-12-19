//@ check-pass
use willclimb_task::{Block, Error, Host, Task};
pub async fn admit<H: Host>(task: &mut Task<'_, H>) -> Result<Block<H, u8>, Error> {
    let pending = Block::reserve(task, 1).await?;
    pending.fill(7)
}
