//@ check-pass
use jillclimb::{CapturedCheckpoint,StoredCheckpoint,RootKey};
pub fn select(capture:&CapturedCheckpoint, stored:&StoredCheckpoint, live:RootKey) {
    let _ = capture.object(live);
    let _ = stored.trusted_object(live.id());
}
