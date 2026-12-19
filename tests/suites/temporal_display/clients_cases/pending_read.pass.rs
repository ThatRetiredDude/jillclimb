//@ check-pass
use jillclimb_temporal_display::{Progress, Read, Ready};
pub fn display(_pending: Read, ready: Ready) -> Progress {
    Progress::Ready(ready)
}
