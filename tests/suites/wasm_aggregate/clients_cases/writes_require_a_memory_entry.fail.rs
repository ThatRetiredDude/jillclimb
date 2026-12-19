//@ check-fail
//@ diagnostic-span: 15..51
use willclimb::{Host, MemoryEntry, Store};
pub fn view<H: Host>(s: &mut Store<'_, H>, m: MemoryEntry) {
    let _ = s.memory_mut(willclimb::MemoryAddr(0));
    //~^ ERROR E0308
}
