//@ check-fail
//@ diagnostic-span: 5..59
use willclimb_snapshot::{Input, SnapshotError, SnapshotReader};
use willclimb_task::{Host, Task};
pub async fn read<'h, H: Host, R: SnapshotReader>(
    bounds: willclimb_snapshot::MemoryBounds, input: &mut Input<'_, H, R>, task: &mut Task<'h, H>, _peer: &mut Task<'h, H>
) -> Result<(), SnapshotError> {
    let memory = input.memory(task, bounds)?;
    core::mem::swap(task, _peer); memory.restore().await?;
    //~^ ERROR E0499
    Ok(())
}
