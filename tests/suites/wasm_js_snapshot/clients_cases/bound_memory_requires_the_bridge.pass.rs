//@ check-pass
use willclimb::{Host, Store, MemoryEntry, SyncDirection};
pub fn refresh<H: Host>(store: &mut Store<'_, H>, entry: MemoryEntry,
                        peer: jillclimb::BoundMirror<'_>, host: &mut willclimb::Mirror<'_>) {
    let _ = store.sync_memory(entry, host);
}
