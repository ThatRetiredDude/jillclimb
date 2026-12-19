//@ check-fail
//@ diagnostic-span: 5..18
use willclimb_snapshot::{InitialEpoch, Input, SnapshotError, SnapshotReader};
use willclimb_task::{Host, Task};
pub async fn read<H: Host, R: SnapshotReader>(
    bounds: willclimb_snapshot::MemoryBounds, input: &mut Input<'_, H, R>, _task: &mut Task<'_, H>
) -> Result<InitialEpoch, SnapshotError> {
    input.count()
    //~^ ERROR E0308
}
