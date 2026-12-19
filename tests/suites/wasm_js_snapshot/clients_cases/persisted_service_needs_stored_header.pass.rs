//@ check-pass
use jillclimb_extension_wasm::{Checkpoint, CheckpointParts};
pub fn decode(parts: CheckpointParts, stored: &jillclimb::StoredCheckpoint, live: &jillclimb::CapturedCheckpoint) {
    let _ = Checkpoint::from_trusted_pair(parts, stored);
}
