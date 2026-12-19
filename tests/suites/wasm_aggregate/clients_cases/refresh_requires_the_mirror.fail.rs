//@ check-fail
//@ diagnostic-span: 83..130
use willclimb::{Host, Store, MemoryEntry, SyncDirection};
pub fn refresh<H: Host>(store: &mut Store<'_, H>, entry: MemoryEntry,
                        mirror: climb_buffer_bytes::BoundMirror<'_, ()>) {
    let _ = willclimb_engine::BridgeMemory::new(store, entry).unwrap().sync_bound(|| Ok::<_, willclimb::Error>(()), SyncDirection::Refresh);
    //~^ ERROR E0308
}
