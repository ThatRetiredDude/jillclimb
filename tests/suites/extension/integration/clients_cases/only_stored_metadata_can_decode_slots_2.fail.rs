//@ check-fail
//@ diagnostic-span: 13..26
use jillclimb::{CapturedCheckpoint,StoredCheckpoint,RootKey};
pub fn select(capture:&CapturedCheckpoint, stored:&StoredCheckpoint, live:RootKey) {
    let _ = stored.object(live);
    //~^ ERROR E0599
    let _ = stored.trusted_object(live.id());
}
