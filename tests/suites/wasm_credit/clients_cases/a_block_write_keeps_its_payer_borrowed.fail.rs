//@ check-fail
//@ diagnostic-span: 5..48
use willclimb_task::{Block, Error, Host, Task};
pub async fn fill<'h, H: Host>(
    block: &mut Block<H, u8>,
    task: &mut Task<'h, H>,
    other: &mut Task<'h, H>,
) -> Result<(), Error> {
    let access = task.blocks();
    let cells = block.write(&access)?;
    access.charge(cells.len()).await?;
    core::mem::swap(task, other); cells.fill(1);
    //~^ ERROR E0499
    core::mem::swap(task, other);
    Ok(())
}
