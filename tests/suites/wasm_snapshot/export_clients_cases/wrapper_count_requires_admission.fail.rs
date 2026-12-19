//@ check-fail
//@ diagnostic-span: 5..18
use willclimb_snapshot::{Input, SnapshotError, SnapshotReader, WrapperCount};
use willclimb_task::Host;
pub fn read<H: Host, R: SnapshotReader>(
    input: &mut Input<'_, H, R>
) -> Result<WrapperCount, SnapshotError> {
    input.count()
    //~^ ERROR E0308
}
