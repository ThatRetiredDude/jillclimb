//@ check-pass
use willclimb_snapshot::{Input, SnapshotError, SnapshotReader, WrapperCount};
use willclimb_task::Host;
pub fn read<H: Host, R: SnapshotReader>(
    input: &mut Input<'_, H, R>
) -> Result<WrapperCount, SnapshotError> {
    input.wrapper_count()
}
