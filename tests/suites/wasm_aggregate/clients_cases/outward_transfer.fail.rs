//@ check-fail
//@ diagnostic-span: 23..89
use willclimb::{Error, MemoryEntry, Host, Mirror, Store};

pub fn sync<H: Host>(store: &mut Store<'_, H>, memory: MemoryEntry, _dst: &mut Mirror<'_>) -> Result<(), Error> {
    store.sync_memory(memory, |_: &[u8], _: core::ops::Range<usize>| Ok::<_, Error>(()))?;
    //~^ ERROR E0308
    Ok(())
}
