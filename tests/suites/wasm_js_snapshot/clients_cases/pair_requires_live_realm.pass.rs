//@ check-pass
use jillclimb_extension_wasm::{BoundBridge, Modules};
pub fn save<H: Modules, J: jillclimb::Runtime>(
    b: &BoundBridge<'_, H>, realm: &jillclimb::Realm<'_, J>,
    earlier: &jillclimb::CapturedCheckpoint, heap: &mut impl jillclimb::SnapshotWriter,
    w: &mut impl willclimb::SnapshotWriter,
) { let _ = b.snapshot_pair(realm, heap, w); }
