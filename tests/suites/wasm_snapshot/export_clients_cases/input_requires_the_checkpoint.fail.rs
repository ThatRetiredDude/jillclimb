//@ check-fail
//@ diagnostic-span: 30..50
use willclimb_snapshot::{Checkpoint, Input, SnapshotReader};
use willclimb_task::Host;
pub fn start<H: Host, R: SnapshotReader>(
    host: &H, reader: &mut R, saved: &Checkpoint
) {
    let _ = Input::new(host, reader, saved.bytes, saved.policy.clone());
    //~^ ERROR E0308
}
