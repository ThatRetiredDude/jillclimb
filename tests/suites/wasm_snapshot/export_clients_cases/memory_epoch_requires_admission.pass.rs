//@ check-pass
use willclimb_snapshot::{InitialEpoch, Input, SnapshotError, SnapshotReader};
use willclimb_task::{Host, Task};
pub async fn read<H: Host, R: SnapshotReader>(
    bounds: willclimb_snapshot::MemoryBounds, input: &mut Input<'_, H, R>, _task: &mut Task<'_, H>
) -> Result<InitialEpoch, SnapshotError> {
    input.memory(_task, bounds)?.restore().await.map(|(epoch, _)| epoch)
}
