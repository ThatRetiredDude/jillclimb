//@ check-pass
use jillclimb_extension_wasm::{BoundBridge, Bridge, Modules};
pub fn save<H: Modules>(
    fresh: &Bridge<'_, H>, installing: &BoundBridge<'_, H, ()>,
    b: &BoundBridge<'_, H>, w: &mut impl willclimb::SnapshotWriter,
) {
    let _ = b.snapshot(w);
}
