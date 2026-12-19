//@ check-fail
//@ diagnostic-span: 5..23
use willclimb_snapshot::{Checkpoint, Output, SnapshotError, SnapshotWriter};
use willclimb_task::Host;
pub fn finish<H: Host, W: SnapshotWriter>(
    out: Output<'_, H, W>
) -> Result<Checkpoint, SnapshotError> {
    Ok(out.checkpoint)
    //~^ ERROR E0609
}
