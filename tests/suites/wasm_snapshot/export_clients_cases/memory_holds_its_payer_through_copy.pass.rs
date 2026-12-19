//@ check-pass
use willclimb_snapshot::{Input, SnapshotError, SnapshotReader};
use willclimb_task::{Host, Task};
pub async fn read<'h, H: Host, R: SnapshotReader>(
    bounds: willclimb_snapshot::MemoryBounds, input: &mut Input<'_, H, R>, task: &mut Task<'h, H>, _peer: &mut Task<'h, H>
) -> Result<(), SnapshotError> {
    let memory = input.memory(task, bounds)?;
    memory.restore().await?;
    Ok(())
}
