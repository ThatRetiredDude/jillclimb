//@ check-fail
//@ diagnostic-span: 15..30
use jillclimb_temporal_display::{Progress, Read, Ready};
pub fn display(_pending: Read, ready: Ready) -> Progress {
    Progress::Ready(_pending)
    //~^ ERROR E0308
}
