//@ check-fail
//@ diagnostic-span: 13..56
use jillclimb::{PeerCapture, Runtime};
pub fn save<J: Runtime>(capture: PeerCapture<'_, J>) {
    let _ = capture.finish(); let _ = capture.finish();
    //~^ ERROR E0382
}
