//@ check-pass
use willclimb_task::{Block, Error, Host, Task};
pub async fn fill<'h, H: Host>(
    block: &mut Block<H, u8>,
    task: &mut Task<'h, H>,
    other: &mut Task<'h, H>,
) -> Result<(), Error> {
    let access = task.blocks();
    let cells = block.write(&access)?;
    access.charge(cells.len()).await?;
    cells.fill(1);
    core::mem::swap(task, other);
    Ok(())
}
