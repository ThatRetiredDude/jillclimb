//@ check-pass
use willclimb_snapshot::{Checkpoint, Output, SnapshotError, SnapshotWriter};
use willclimb_task::{Host, Task};
pub fn capture<'a, H: Host, W: SnapshotWriter>(
    task: &mut Task<'a, H>, _other: &mut Task<'a, H>, writer: &mut W
) -> Result<Checkpoint, SnapshotError> {
    let out = Output::new(task, writer)?;
    out.finish()
}
