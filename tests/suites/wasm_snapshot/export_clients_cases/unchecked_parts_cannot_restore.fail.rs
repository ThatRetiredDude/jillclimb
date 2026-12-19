//@ check-fail
//@ diagnostic-span: 5..14
use willclimb_snapshot::{Checkpoint, CheckpointParts, SnapshotError};
pub fn admit(parts: CheckpointParts) -> Result<Checkpoint, SnapshotError> {
    Ok(parts)
    //~^ ERROR E0308
}
