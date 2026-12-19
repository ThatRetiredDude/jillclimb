//@ check-fail
//@ diagnostic-span: 18..57
use willclimb_task::{Block, Error, Host, Task};
pub async fn restore<H: Host>(task: &mut Task<'_, H>) -> Result<Block<H, u8>, Error> {
    let pending = Block::reserve(task, 1).await?;
    let staged = pending.stage(7, || Ok::<_, Error>(()))?;
    //~^ ERROR E0061
    staged.decode(|| Ok(7))
}
