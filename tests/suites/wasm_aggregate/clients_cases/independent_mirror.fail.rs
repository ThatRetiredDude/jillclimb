//@ check-fail
//@ diagnostic-span: 11..33
use willclimb::{Error, Host, MemoryEntry, Mirror, Store};
pub fn copy<H: Host>(store: &mut Store<'_, H>, id: MemoryEntry, _dst: &mut Mirror<'_>,
                     _bank: &mut climb_buffer_bytes::Mirror<'_>) -> Result<(), Error> {
    store.sync_memory(id, _bank)?;
    //~^ ERROR E0308
    Ok(())
}
