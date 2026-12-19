//@ check-pass
use willclimb_snapshot::{Checkpoint, CheckpointParts, SnapshotError};
pub fn admit(parts: CheckpointParts) -> Result<Checkpoint, SnapshotError> {
    Checkpoint::from_trusted_parts(parts)
}
