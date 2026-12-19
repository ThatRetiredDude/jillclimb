//@ check-fail
//@ diagnostic-span: 5..66
use jillclimb::{ExtensionHost, NativeCall};
use jillclimb_extension_transfer::Transfer;
use willclimb::{Error, Host, Store};

pub async fn sync<H: Host, J: ExtensionHost>(
    store: &mut Store<'_, H>, call: &mut NativeCall<'_, J>,
    memory: willclimb::MemoryEntry, buffer: jillclimb::ObjectId, len: usize,
) -> Result<(), Error> {
    let transfer = Transfer::new(store, call, memory, buffer, len, willclimb::SyncDirection::Refresh).await?;
    let _ = store.memory_grow(memory, 1).await?; transfer.apply()
    //~^ ERROR E0499
}
