//@ check-fail
//@ diagnostic-span: 13..35
use jillclimb::{CapturedCheckpoint,StoredCheckpoint,RootKey};
pub fn select(capture:&CapturedCheckpoint, stored:&StoredCheckpoint, live:RootKey) {
    let _ = capture.object(live);
    let _ = capture.trusted_object(live.id());
    //~^ ERROR E0599
}
