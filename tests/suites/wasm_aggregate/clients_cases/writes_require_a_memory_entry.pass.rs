//@ check-pass
use willclimb::{Host, MemoryEntry, Store};
pub fn view<H: Host>(s: &mut Store<'_, H>, m: MemoryEntry) {
    let _ = s.memory_mut(m);
}
