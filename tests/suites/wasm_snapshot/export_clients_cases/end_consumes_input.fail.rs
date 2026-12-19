//@ check-fail
//@ diagnostic-span: 5..37
use willclimb_snapshot::{Input, SnapshotError, SnapshotReader};
use willclimb_task::Host;
pub fn finish<H: Host, R: SnapshotReader>(
    input: Input<'_, H, R>
) -> Result<(), SnapshotError> {
    let _ = input.end(); input.end()
    //~^ ERROR E0382
}
