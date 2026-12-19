//@ check-pass
use willclimb_snapshot::{Checkpoint, Output, SnapshotError, SnapshotWriter};
use willclimb_task::Host;
pub fn finish<H: Host, W: SnapshotWriter>(
    out: Output<'_, H, W>
) -> Result<Checkpoint, SnapshotError> {
    out.finish()
}
