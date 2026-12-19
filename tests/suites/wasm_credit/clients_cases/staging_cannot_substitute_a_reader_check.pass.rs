//@ check-pass
use willclimb_task::{Block, Error, Host, Task};
pub async fn restore<H: Host>(task: &mut Task<'_, H>) -> Result<Block<H, u8>, Error> {
    let pending = Block::reserve(task, 1).await?;
    let staged = pending.stage(7)?;
    staged.decode(|| Ok(7))
}
