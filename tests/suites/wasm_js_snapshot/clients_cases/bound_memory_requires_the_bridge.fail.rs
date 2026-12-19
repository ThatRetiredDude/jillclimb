//@ check-fail
//@ diagnostic-span: 19..66
use willclimb::{Host, Store, MemoryEntry, SyncDirection};
pub fn refresh<H: Host>(store: &mut Store<'_, H>, entry: MemoryEntry,
                        peer: jillclimb::BoundMirror<'_>, host: &mut willclimb::Mirror<'_>) {
    let _ = store.sync_bound(entry, peer, SyncDirection::Refresh);
    //~^ ERROR E0599
}
