//@ check-fail
//@ diagnostic-span: 5..21
use jillclimb_extension_wasm::SnapshotPair;
pub fn split(mut pair: SnapshotPair, older: jillclimb::CapturedCheckpoint) {
    pair.js = older;
    //~^ ERROR E0616
}
