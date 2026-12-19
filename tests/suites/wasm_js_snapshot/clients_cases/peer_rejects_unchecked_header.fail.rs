//@ check-fail
//@ diagnostic-span: 13..27
use jillclimb::{PeerCapture, Runtime};
pub fn save<J: Runtime>(capture: PeerCapture<'_, J>) {
    let _ = capture.header;
    //~^ ERROR E0616
}
