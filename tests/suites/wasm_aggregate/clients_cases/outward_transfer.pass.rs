//@ check-pass
use willclimb::{Error, MemoryEntry, Host, Mirror, Store};

pub fn sync<H: Host>(store: &mut Store<'_, H>, memory: MemoryEntry, _dst: &mut Mirror<'_>) -> Result<(), Error> {
    store.sync_memory(memory, _dst)?;
    Ok(())
}
