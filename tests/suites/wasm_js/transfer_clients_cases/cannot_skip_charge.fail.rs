//@ check-fail
//@ diagnostic-span: 5..115
use jillclimb::{ExtensionHost, NativeCall};
use jillclimb_extension_transfer::Transfer;
use willclimb::{Error, Host, Store};

pub async fn sync<H: Host, J: ExtensionHost>(
    store: &mut Store<'_, H>, call: &mut NativeCall<'_, J>,
    memory: willclimb::MemoryEntry, buffer: jillclimb::ObjectId, len: usize,
) -> Result<(), Error> {
    let transfer: Transfer<'_, '_, H> = call.bound_mirror_by_id(buffer, false, len).map_err(|_| Error::Argument)?;
    //~^ ERROR E0308
    transfer.apply()
}
