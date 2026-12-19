//@ check-pass
use willclimb_snapshot::{Input, SnapshotError, SnapshotReader};
use willclimb_task::Host;
pub fn finish<H: Host, R: SnapshotReader>(
    input: Input<'_, H, R>
) -> Result<(), SnapshotError> {
    input.end()
}
