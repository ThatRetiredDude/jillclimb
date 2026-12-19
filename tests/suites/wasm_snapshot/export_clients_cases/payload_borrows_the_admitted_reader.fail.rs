//@ check-fail
//@ diagnostic-span: 5..37
use willclimb_snapshot::{Input, SnapshotError, SnapshotReader};
use willclimb_task::Host;
pub fn read<H: Host, R: SnapshotReader>(
    input: &mut Input<'_, H, R>,
) -> Result<(), SnapshotError> {
    let mut payload = input.payload(1)?;
    input.value()?; payload.value()?;
    //~^ ERROR E0499
    payload.finish()
}
