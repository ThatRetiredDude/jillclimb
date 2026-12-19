//@ check-pass
use willclimb_snapshot::{Checkpoint, Input, SnapshotReader};
use willclimb_task::Host;
pub fn start<H: Host, R: SnapshotReader>(
    host: &H, reader: &mut R, saved: &Checkpoint
) {
    let _ = Input::new(host, reader, saved, saved.policy.clone());
}
