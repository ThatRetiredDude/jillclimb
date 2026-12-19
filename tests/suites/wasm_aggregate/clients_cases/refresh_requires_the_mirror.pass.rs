//@ check-pass
use willclimb::{Host, Store, MemoryEntry, SyncDirection};
pub fn refresh<H: Host>(store: &mut Store<'_, H>, entry: MemoryEntry,
                        mirror: climb_buffer_bytes::BoundMirror<'_, ()>) {
    let _ = willclimb_engine::BridgeMemory::new(store, entry).unwrap().sync_bound(mirror, SyncDirection::Refresh);
}
