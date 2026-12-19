//@ check-pass
use jillclimb_extension_wasm::SnapshotPair;
pub fn split(mut pair: SnapshotPair, older: jillclimb::CapturedCheckpoint) {
    let _ = pair.into_parts();
}
