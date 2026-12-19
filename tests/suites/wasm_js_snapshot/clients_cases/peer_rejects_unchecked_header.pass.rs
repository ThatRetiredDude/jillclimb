//@ check-pass
use jillclimb::{PeerCapture, Runtime};
pub fn save<J: Runtime>(capture: PeerCapture<'_, J>) {
    let _ = capture.finish();
}
