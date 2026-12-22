//! Metered synchronization between a Wasm memory and its JavaScript mirror.
#![no_std]
#![forbid(unsafe_code)]

use jillclimb::{DispatchMirror, ExtensionHost, NativeCall, ObjectId};
use willclimb::{Error, Host, MemoryEntry, Store, SyncDirection};

/// One charge covers a single transfer between these peers. The store
/// and mirror stay exclusively borrowed until the transfer is consumed.
#[must_use]
pub struct Transfer<'a, 's, H: Host> {
    memory: willclimb_engine::BridgeMemory<'a, 's, H>,
    mirror: DispatchMirror<'a>,
    direction: SyncDirection,
}

impl<'a, 's, H: Host> Transfer<'a, 's, H> {
    pub async fn new<J>(
        store: &'a mut Store<'s, H>,
        call: &'a mut NativeCall<'_, J>,
        memory: MemoryEntry,
        buffer: ObjectId,
        len: usize,
        direction: SyncDirection,
    ) -> Result<Self, Error>
    where
        J: ExtensionHost,
    {
        let mut memory = willclimb_engine::BridgeMemory::new(store, memory)?;
        // Only shared growth can leave a live prefix. No record length
        // authorizes work beyond the current memory.
        let (full, shared) = memory.extent(call.mirror_payer())?;
        if len > full || (!shared && len != full) {
            return Err(Error::Argument);
        }
        // A JS mismatch authorizes no byte charge. Dropping this staged
        // mirror leaves the detach key and synchronization state untouched.
        let len = call
            .bound_mirror_by_id(buffer, shared, len)
            .map_err(|_| Error::InvalidState)?
            .byte_length();
        memory.charge(len, call.mirror_payer()).await?;
        // Either host can cancel or change its view while fuel is pending.
        if len > memory.extent(call.mirror_payer())?.0 {
            return Err(Error::InvalidState);
        }
        let mirror = call
            .bound_mirror_by_id(buffer, shared, len)
            .map_err(|_| Error::InvalidState)?;
        Ok(Self {
            memory,
            mirror,
            direction,
        })
    }

    pub fn apply(self) -> Result<(), Error> {
        self.memory
            .sync_bound(self.mirror, self.direction)
            .map(|_| ())
    }
}
