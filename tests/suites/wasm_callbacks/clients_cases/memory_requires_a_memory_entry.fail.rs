//@ check-fail
//@ diagnostic-span: 15..25
use willclimb::{Host, MemoryEntry, Store, TableAddr};
pub fn view<H: Host>(s: &Store<'_, H>, addr: MemoryEntry, _t: TableAddr) {
    let _ = s.memory(_t);
    //~^ ERROR E0308
}
