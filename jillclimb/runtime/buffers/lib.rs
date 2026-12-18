//! Realm-local ownership of `ArrayBuffer` storage. Views share a buffer
//! identity and obtain a fresh witness for each access. Explicit host grants
//! route all accesses to a shared data block without exposing a byte slice.

#![no_std]

use core::convert::Infallible;
use core::future::ready;
use core::mem::{size_of_val, swap};
use core::ops::Range;
use core::pin::pin;

use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{
    Budget, Cancellation, Capability, Fault, Host, Reservation, Resource, Stop,
};
use jillclimb_shared_lane::Lane;
use jillclimb_shared_memory::Grant;
use jillclimb_shared_wait::WaitSignal;
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer};
use jillclimb_typed_array::{Buffer, Transfer};

pub use climb_mirror::{MemoryId, MirrorId, MirrorTransfer};
pub use jillclimb_shared_memory::{
    BindError, BindingError, Block, Resized, SharedError, SharedId, SharedMemory,
};

const HAS_CAPACITY: u64 = 1 << 63;
const HAS_SERIALS: u64 = 1 << 62;
const FIXED_SHARED: u8 = 2;
const MIRRORED_SHARED: u8 = 4;

/// Storage for one agent. Private slots and bytes are exclusively owned.
/// Other agents can share a block only through an explicit binding.
pub trait BufferHost: Host {
    /// Largest contiguous data block this host can represent, in bytes.
    /// Supply a smaller value only for a permanent addressing constraint.
    /// Optional quotas belong to the policy. Allocation can still fail.
    const ADDRESSABLE_BYTES: usize = usize::MAX;

    type BufferBytes: AsRef<[u8]> + AsMut<[u8]> + Send;
    type BufferSlots: AsRef<[BufferSlot<Self::BufferBytes>]>
        + AsMut<[BufferSlot<Self::BufferBytes>]>
        + Send
        + Sync;

    /// Permit this agent to execute synchronous `Atomics.wait`.
    /// The executor thread itself must never block.
    fn can_suspend(&self) -> bool {
        false
    }

    /// Subscribe the task before rechecking the durable notification and
    /// optional UTC deadline. Reschedule it on notify, cancellation,
    /// revocation or timeout. Drop must unsubscribe it. A wake only asks
    /// the interpreter to recheck the signal and clock. None denies service.
    fn suspend(
        &self,
        _signal: WaitSignal<'_>,
        _deadline: Option<i64>,
    ) -> impl Future<Output = Result<Option<()>, Self::Error>> + Send {
        ready(Ok(None))
    }

    /// Hint the cluster scheduler after selecting remote waiters.
    /// This must return promptly. The interpreter has released the
    /// monitor and retains durable signals until each owner acts.
    fn wake_waiters(&self) {}

    /// Resolve an active grant. Returning None revokes future accesses.
    /// Keys are local to this host and must never be retargeted.
    fn shared_memory(&self, _key: SharedId) -> Option<&SharedMemory<'_>> {
        None
    }

    /// Look up the permanent token for a live block. Use one token for
    /// all aliases and never recycle it. Retain the entry while any
    /// checkpoint can reopen it. Keep the block alive for all live grants.
    /// The host handles cleanup even after failed exports and restores.
    /// This bounded lookup must not perform I/O or change the registry.
    fn escrow_shared(&self, _key: SharedId) -> Result<Option<SharedToken>, Self::Error> {
        Ok(None)
    }

    /// Look up a local grant. Before restore, scope grants to the tenant
    /// and authenticated checkpoint. A token alone grants no authority.
    /// Restore reconnects to live storage, including writes and growth
    /// since export. This bounded lookup must not perform I/O or change
    /// the registry. Revoke subsequent accesses via `shared_memory`.
    fn authorize_shared(&self, _token: SharedToken) -> Result<Option<SharedId>, Self::Error> {
        Ok(None)
    }

    fn buffer_slots(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::BufferSlots, Self::Error>> + Send;
    fn buffer_bytes(
        &self,
        count: usize,
    ) -> impl Future<Output = Result<Self::BufferBytes, Self::Error>> + Send;
}

pub struct Buffers<H: BufferHost> {
    slots: Storage<H::BufferSlots>,
    count: usize,
    issued: u64,
}

impl<H: BufferHost> Buffers<H> {
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            count: 0,
            issued: 0,
        }
    }

    pub const fn gc_len(&self) -> GcResult<usize> {
        Ok(self.count)
    }

    pub fn gc_visit(&mut self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        let index = BufferId(id).slot(self.count)?;
        match &mut self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?.0 {
            Slot::Fixed(base) => base.last.gc(gc),
            Slot::Prefix { owner, .. } => owner.gc(gc),
            Slot::Local(_) | Slot::Shared(_) => Ok(()),
            Slot::Vacant | Slot::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    pub fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        let mut count = 0usize;
        for index in 0..self.count {
            gc.check()?;
            let id = u32::try_from(index).map_err(|_| Fault::Overflow)?;
            if gc.mapped(Space::Buffer, id)?.is_some() {
                self.gc_visit(id, gc)?;
                if count != index {
                    let slots = self.slots.write()?;
                    let slot = core::mem::take(slots.get_mut(index).ok_or(Fault::Capacity)?);
                    *slots.get_mut(count).ok_or(Fault::Capacity)? = slot;
                }
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            } else {
                let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
                let bytes = match &slot.0 {
                    Slot::Local(entry) => entry.shape.byte_length(),
                    Slot::Fixed(base) => base.length,
                    Slot::Prefix { .. } => 0,
                    Slot::Shared(grant) => grant.bytes(),
                    Slot::Vacant | Slot::Escrow(_) => return Err(Fault::InvalidState),
                };
                slot.0 = Slot::Vacant;
                budget.release(Resource::MemoryBytes, bytes)?;
            }
        }
        self.count = count;
        if count == 0 {
            let bytes = size_of_val(self.slots.read()?);
            self.slots = Storage::empty();
            budget.release(Resource::MemoryBytes, bytes)?;
        }
        Ok(())
    }

    /// A growable block must be addressable up to its declared maximum.
    /// Detached buffers keep historical view bounds but own no data block.
    pub const fn addressable(shape: Buffer) -> bool {
        shape.max_byte_length() <= H::ADDRESSABLE_BYTES
    }

    /// Stage a new identity and a zeroed block, charging peak usage across
    /// both host requests. Dropping the result aborts the creation.
    pub async fn prepare<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        shape: Buffer,
    ) -> Result<Prepared<'a, H>, Fault<H::Error>> {
        pin!(self.prepare_data(host, budget, shape, &[])).await
    }

    /// Copy directly into a fresh fixed-length block under the same credit
    /// and cancellation checks as zero initialization.
    pub async fn prepare_bytes<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        bytes: &[u8],
    ) -> Result<Prepared<'a, H>, Fault<H::Error>> {
        let shape = Buffer::new(bytes.len(), None).map_err(|_| Fault::Overflow)?;
        pin!(self.prepare_data(host, budget, shape, bytes)).await
    }

    async fn prepare_data<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        shape: Buffer,
        source: &[u8],
    ) -> Result<Prepared<'a, H>, Fault<H::Error>> {
        if shape.is_protected() {
            return Err(Fault::InvalidState);
        }
        if !Self::addressable(shape) {
            budget.check(host)?;
            return Err(Fault::Overflow);
        }
        let id = BufferId(u32::try_from(self.count).map_err(|_| Fault::Overflow)?);
        let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let growth = if self.count == self.slots.capacity() {
            let capacity = self
                .count
                .checked_add(1)
                .and_then(usize::checked_next_power_of_two)
                .ok_or(Fault::Overflow)?;
            memory.charge_fuel(host, capacity).await?;
            let buffer =
                pin!(memory.extend_storage(host, capacity, || host.buffer_slots(capacity))).await?;
            let mut slots = Storage::accepted(buffer, capacity);
            Self::initialize_slots(host, &mut memory, &mut slots)?;
            Some(slots)
        } else {
            None
        };
        memory.charge_fuel(host, shape.byte_length()).await?;
        let mut entry = pin!(Self::allocate(host, &mut memory, shape)).await?;
        entry
            .copy_from(host, &mut memory, source)
            .map_err(Fault::widen)?;
        Ok(Prepared {
            buffers: self,
            host,
            memory,
            id,
            entry,
            growth,
        })
    }

    /// Replace an isolated shared buffer with an existing host block.
    /// Aliases keep their local identity. No bytes cross into the block.
    /// The caller excludes pending waits before binding.
    pub async fn bind(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        key: SharedId,
    ) -> Result<(), BindError<Infallible>> {
        budget.fuel(host, 1).await.map_err(Stop::fault)?;
        let slot = self.slot_mut(id)?;
        let entry = match slot {
            Slot::Local(entry) => entry,
            Slot::Shared(_) | Slot::Fixed(_) | Slot::Prefix { .. } => {
                return Err(BindError::AlreadyBound);
            }
            Slot::Vacant | Slot::Escrow(_) => return Err(Fault::InvalidState.into()),
        };
        if !entry.shape.is_shared() {
            return Err(BindError::WrongKind);
        }
        let bytes = entry.bytes()?.len();
        let block = host
            .shared_memory(key)
            .ok_or(Fault::MissingCapability(Capability::SharedMemory))?;
        let (grant, size) = Grant::bind(key, block, entry.shape)?;
        budget.memory(host, size).await.map_err(Stop::fault)?;
        // A host can revoke the backing while credit is pending.
        grant.resolve(host.shared_memory(key))?;
        let mut memory = budget
            .reserve_live(host, Resource::MemoryBytes, size)
            .map_err(Stop::fault)?;
        // Keep the charge for the old bytes through their host destructor.
        memory.reclaim_storage(bytes)?;
        *slot = Slot::Shared(grant);
        memory.shrink(bytes)?;
        memory.keep();
        Ok(())
    }

    /// Pin a fixed, isolated shared buffer to the realm. On growth, keep
    /// the original identity as the sole owner of the largest allocation.
    /// All subsequent identities refer directly to that owner, so accessing
    /// even the oldest view takes constant time after repeated growth.
    /// The caller charges for copying the old prefix before this commit.
    pub fn bind_local_shared(
        &mut self,
        budget: &mut Budget,
        previous: Option<SharedPrefix<BufferId>>,
        new: BufferId,
    ) -> Result<(), Fault<H::Error>> {
        let Slot::Local(entry) = self.slot(new)? else {
            return Err(Fault::InvalidState);
        };
        if !entry.shape.is_shared() || !entry.shape.is_fixed_length() {
            return Err(Fault::InvalidState);
        }
        let length = entry.bytes()?.len();
        let Some(previous) = previous else {
            let slot = self.slot_mut(new)?;
            let Slot::Local(entry) = slot else {
                return Err(Fault::InvalidState);
            };
            *slot = Slot::Fixed(Fixed {
                mirror: Mirror::Unbound,
                first: length,
                length,
                last: new,
                data: entry.data.take(),
            });
            return Ok(());
        };
        let (previous, expected) = match previous {
            SharedPrefix::Local(id) => (id, Mirror::Unbound),
            SharedPrefix::Mirror(id, memory) => (id, Mirror::Clean(memory)),
        };
        let owner = self.owner(previous)?;
        let indices = [owner.slot(self.count)?, new.slot(self.count)?];
        let [base, target] = self
            .slots
            .write()?
            .get_disjoint_mut(indices)
            .map_err(|_| Fault::InvalidState)?;
        let (Slot::Fixed(fixed), Slot::Local(entry)) = (&mut base.0, &mut target.0) else {
            return Err(Fault::InvalidState);
        };
        if previous != fixed.last
            || new.index() <= previous.index()
            || length < fixed.length
            || fixed.mirror != expected
        {
            return Err(Fault::InvalidState);
        }
        let source = fixed.bytes()?;
        let prefix = entry
            .bytes_mut()?
            .get_mut(..source.len())
            .ok_or(Fault::Capacity)?;
        budget.release(Resource::MemoryBytes, source.len())?;
        prefix.copy_from_slice(source);
        fixed.length = length;
        fixed.last = new;
        fixed.data = entry.data.take();
        target.0 = Slot::Prefix {
            owner,
            shape: entry.shape,
        };
        Ok(())
    }

    /// Apply a checked resize or growth. Failure leaves the original block
    /// visible to every alias. Bytes lost through shrinkage never reappear.
    pub async fn resize(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        shape: Buffer,
    ) -> Result<Resized, Fault<H::Error>> {
        budget.check(host)?;
        if matches!(self.slot(id)?, Slot::Shared(_)) {
            loop {
                budget.charge_fuel(host, 1).await?;
                let block = self.shared(host, id)?.ok_or(Fault::InvalidState)?;
                budget.check(host)?;
                if let Some(result) = block.try_grow(shape)? {
                    return Ok(result);
                }
            }
        }
        let original = self.get(id)?.0;
        let next = if original.is_shared() {
            original.grown(shape.byte_length())
        } else {
            original.resized(shape.byte_length())
        };
        if next != Ok(shape) {
            return Err(Fault::InvalidState);
        }
        if shape == original {
            return Ok(Resized::Complete);
        }
        let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
        memory.charge_fuel(host, shape.byte_length()).await?;
        let mut entry = pin!(Self::allocate(host, &mut memory, shape)).await?;
        let old = self.entry_mut(id)?;
        entry
            .copy_from(host, &mut memory, old.bytes()?)
            .map_err(Fault::widen)?;
        memory.check(host)?;
        memory.release(Resource::MemoryBytes, original.byte_length())?;
        *old = entry;
        memory.keep();
        Ok(Resized::Complete)
    }

    /// Stage a bulk write. Source views see the original bytes, including
    /// when source and destination overlap. A fault discards the replacement.
    pub async fn update<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        write: impl FnOnce(&Self, &mut [u8], &mut Budget) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>> {
        pin!(
            self.update_async(host, budget, id, async |original, bytes, meter| {
                write(original, bytes, meter)
            })
        )
        .await
    }

    /// The destination here is always a private replacement. Reading another
    /// agent's source into it may suspend without publishing a partial edit.
    pub async fn update_async<T>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        write: impl AsyncFnOnce(&Self, &mut [u8], &mut Budget) -> Result<T, Fault<H::Error>>,
    ) -> Result<T, Fault<H::Error>> {
        let original = self.get(id)?.0;
        if original.is_detached() || original.is_immutable() {
            return Err(Fault::InvalidState);
        }
        budget.charge_fuel(host, original.byte_length()).await?;
        let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let mut replacement = pin!(Self::allocate(host, &mut memory, original)).await?;
        let bytes = replacement.bytes_mut()?;
        copy_and_zero(host, &mut memory, self.get(id)?.1, bytes).map_err(Stop::fault)?;
        let result = pin!(write(self, bytes, &mut memory)).await?;
        if matches!(self.slot(id)?, Slot::Fixed(_) | Slot::Prefix { .. }) {
            // An older wrapper can only overwrite its own visible prefix.
            memory.charge_fuel(host, bytes.len()).await?;
            let destination = self.get_mut(id)?.1;
            if destination.len() != bytes.len() {
                return Err(Fault::Capacity);
            }
            memory.check(host)?;
            for (dst, src) in destination.iter_mut().zip(bytes) {
                *dst = *src;
            }
            return Ok(result);
        }
        let old = self.entry_mut(id)?;
        memory.check(host)?;
        memory.release(Resource::MemoryBytes, original.byte_length())?;
        replacement.mirror = old.mirror;
        replacement.mirror.invalidate();
        *old = replacement;
        memory.keep();
        Ok(result)
    }

    pub fn detach(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
    ) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        self.entry_mut(id)?.detach(budget, 0)
    }

    pub fn shape(&self, host: &H, id: BufferId) -> Result<Buffer, Fault<H::Error>> {
        match self.slot(id)? {
            Slot::Local(_) | Slot::Fixed(_) | Slot::Prefix { .. } => Ok(self.get(id)?.0),
            Slot::Shared(grant) => grant.resolve(host.shared_memory(grant.key()))?.shape(),
            Slot::Vacant | Slot::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    /// Return a checked local registry key only for externally shared storage.
    pub fn shared_id<E>(&self, host: &H, id: BufferId) -> Result<Option<SharedId>, Fault<E>> {
        match self.slot(id)? {
            Slot::Local(_) | Slot::Fixed(_) | Slot::Prefix { .. } => Ok(None),
            Slot::Shared(grant) => {
                grant.resolve(host.shared_memory(grant.key()))?;
                Ok(Some(grant.key()))
            }
            Slot::Vacant | Slot::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    /// Distinct objects and different registry keys can share one data block.
    pub fn same_block(&self, host: &H, a: BufferId, b: BufferId) -> Result<bool, Fault<H::Error>> {
        let left = self.shared(host, a)?;
        let right = self.shared(host, b)?;
        Ok(match (left, right) {
            (Some(left), Some(right)) => left.same(right),
            (None, None) => self.owner(a)? == self.owner(b)?,
            (Some(_), None) | (None, Some(_)) => false,
        })
    }

    /// Borrow an aligned integer location for one synchronous operation.
    /// Reacquire after an await. No guest handle or slice accompanies it.
    pub fn shared_lane<'h>(
        &self,
        host: &'h H,
        id: BufferId,
        range: Range<usize>,
    ) -> Result<Option<Lane<'h>>, Fault<H::Error>> {
        let Some(block) = self.shared(host, id)? else {
            return Ok(None);
        };
        Ok(Some(block.lane(range)?))
    }

    pub fn read(
        &self,
        host: &H,
        id: BufferId,
        range: Range<usize>,
        out: &mut [u8],
    ) -> Result<(), Fault<H::Error>> {
        if let Some(block) = self.shared(host, id)? {
            return block.read(range, out);
        }
        let bytes = self.get(id)?.1.get(range).ok_or(Fault::Capacity)?;
        if bytes.len() != out.len() || out.len() > 8 {
            return Err(Fault::InvalidState);
        }
        out.copy_from_slice(bytes);
        Ok(())
    }

    pub fn write(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        range: Range<usize>,
        src: &[u8],
    ) -> Result<(), Fault<H::Error>> {
        if let Some(block) = self.shared(host, id)? {
            return block.write(host, budget, range, src).map_err(Fault::widen);
        }
        let bytes = self.get_mut(id)?.1.get_mut(range).ok_or(Fault::Capacity)?;
        if bytes.len() != src.len() || src.len() > 8 {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        bytes.copy_from_slice(src);
        Ok(())
    }

    /// Slice access is only possible for exclusive, realm-local storage.
    pub fn get(&self, id: BufferId) -> Result<(Buffer, &[u8]), Fault<H::Error>> {
        match self.slot(id)? {
            Slot::Local(entry) => Ok((entry.shape, entry.bytes()?)),
            Slot::Fixed(base) => base.view(fixed_shape(base.first)?),
            Slot::Prefix { owner, shape } => {
                let Slot::Fixed(base) = self.slot(*owner)? else {
                    return Err(Fault::InvalidState);
                };
                base.view(*shape)
            }
            Slot::Shared(_) => Err(Fault::Unsupported),
            Slot::Vacant | Slot::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    /// A native memory retains its binding across JS collections. Use
    /// birth order, never a slot which may move or be reused.
    pub fn mirror_id(&self, id: BufferId) -> Result<MirrorId, Fault<H::Error>> {
        let owner = self.owner(id)?;
        let slots = self.slots.read()?;
        let serial = |id: BufferId| {
            let slot = slots.get(id.slot(self.count)?).ok_or(Fault::Capacity)?;
            u32::try_from(slot.1).map_err(|_| Fault::<H::Error>::Overflow)
        };
        MirrorId::new(serial(owner)?, serial(id)?).ok_or(Fault::InvalidState)
    }

    /// Only the current owner may release a protected block for detachment.
    pub fn release_mirror(
        &mut self,
        id: BufferId,
        memory: MemoryId,
    ) -> Result<(), Fault<H::Error>> {
        let entry = self.entry_mut(id)?;
        entry.shape = entry.unprotected(memory)?;
        entry.mirror = Mirror::Unbound;
        Ok(())
    }

    /// Check ownership and cancellation before removing detach protection.
    /// No host callback can intervene before the old storage is invalidated.
    pub fn detach_mirror(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        memory: MemoryId,
    ) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        let entry = self.entry_mut(id)?;
        let shape = entry.unprotected(memory)?;
        let detached = shape.detached().map_err(|_| Fault::InvalidState)?;
        budget.release(Resource::MemoryBytes, shape.byte_length())?;
        entry.shape = detached;
        entry.mirror = Mirror::Unbound;
        entry.data = None;
        Ok(())
    }

    /// Transfer bytes through the newest view. All shared prefixes use the
    /// original owner's mirror state, even after the backing allocation grows.
    pub fn sync(
        &mut self,
        id: BufferId,
        shared: bool,
        memory: MemoryId,
        transfer: MirrorTransfer<'_>,
    ) -> Result<(), Fault<H::Error>> {
        let owner = self.owner(id)?;
        match self.slot_mut(owner)? {
            Slot::Local(entry) => {
                if shared {
                    return Err(Fault::InvalidState);
                }
                let protected = entry.shape.protect(true).map_err(|_| Fault::InvalidState)?;
                entry.mirror.transfer(
                    memory,
                    &mut entry.data,
                    protected.byte_length(),
                    transfer,
                )?;
                entry.shape = protected;
                Ok(())
            }
            Slot::Fixed(base) => {
                if !shared || id != base.last {
                    return Err(Fault::InvalidState);
                }
                base.mirror
                    .transfer(memory, &mut base.data, base.length, transfer)
            }
            Slot::Vacant | Slot::Prefix { .. } | Slot::Shared(_) | Slot::Escrow(_) => {
                Err(Fault::InvalidState)
            }
        }
    }

    pub fn get_mut(&mut self, id: BufferId) -> Result<(Buffer, &mut [u8]), Fault<H::Error>> {
        if matches!(self.slot(id)?, Slot::Fixed(_) | Slot::Prefix { .. }) {
            let shape = self.get(id)?.0;
            let owner = self.owner(id)?;
            let Slot::Fixed(base) = self.slot_mut(owner)? else {
                return Err(Fault::InvalidState);
            };
            let bytes = match &mut base.data {
                Some(data) => data.as_mut(),
                None => &mut [],
            };
            if bytes.len() != base.length {
                return Err(Fault::Capacity);
            }
            let view = bytes
                .get_mut(..shape.byte_length())
                .ok_or(Fault::Capacity)?;
            base.mirror.invalidate();
            return Ok((shape, view));
        }
        let entry = self.entry_mut(id)?;
        Ok((entry.shape, entry.bytes_mut()?))
    }

    /// Restore must also verify that each identity occurs in exactly one
    /// buffer object. Views reference that object through the heap.
    pub const fn count(&self) -> usize {
        self.count
    }

    pub fn write_snapshot<W>(
        &self,
        host: &H,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        out.begin("buffers")?;
        let count = u64::try_from(self.count).map_err(|_| Fault::Overflow)?;
        // Buffer IDs are 32-bit. Flag a table with excess capacity after
        // compaction so import can reproduce its exact growth schedule.
        let excess = self.count != 0
            && self.count.checked_next_power_of_two() != Some(self.slots.capacity());
        let serials = self.issued != count;
        let flags = if excess { HAS_CAPACITY } else { 0 } | if serials { HAS_SERIALS } else { 0 };
        out.named_u64("count", count | flags)?;
        if serials {
            out.named_u64("issued", self.issued)?;
        }
        if excess {
            out.named_size("capacity", self.slots.capacity())?;
        }
        for index in 0..self.count {
            out.begin("buffer")?;
            if serials {
                out.named_u64(
                    "serial",
                    self.slots.read()?.get(index).ok_or(Fault::Capacity)?.1,
                )?;
            }
            let id = BufferId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
            if let Slot::Shared(grant) = self.slot(id)? {
                out.check()?;
                let key = grant.key();
                let token = host.escrow_shared(key).map_err(Fault::Host)?;
                out.check()?;
                let token = token.ok_or(Fault::Unsupported)?;
                let block = grant.resolve(host.shared_memory(key))?;
                block.shape()?.write_snapshot(out)?;
                out.named_u8("sharing", 1)?;
                out.named_u64("token", token.get())?;
                let waiters = block.memory().waiter_capacity();
                out.named_flag("has_waiters", waiters.is_some())?;
                if let Some(capacity) = waiters {
                    out.named_size("waiter_capacity", capacity)?;
                }
                out.end()?;
                continue;
            }
            let bytes = match self.slot(id)? {
                Slot::Fixed(base) => {
                    fixed_shape(base.length)?.write_snapshot(out)?;
                    let owned = base.mirror != Mirror::Unbound;
                    out.named_u8(
                        "sharing",
                        if owned { MIRRORED_SHARED } else { FIXED_SHARED },
                    )?;
                    out.named_size("first", base.first)?;
                    if owned {
                        base.mirror.write_snapshot(out)?;
                    }
                    base.bytes()?
                }
                Slot::Prefix { owner, shape } => {
                    shape.write_snapshot(out)?;
                    out.named_u8("sharing", 3)?;
                    out.named_u32("owner_id", owner.index())?;
                    out.end()?;
                    continue;
                }
                Slot::Local(entry) => {
                    entry.shape.write_snapshot(out)?;
                    if entry.shape.is_shared() {
                        out.named_u8("sharing", 0)?;
                    } else if entry.shape.is_protected() {
                        let owned = entry.mirror != Mirror::Protected;
                        out.named_flag("has_memory", owned)?;
                        if owned {
                            entry.mirror.write_snapshot(out)?;
                        }
                    }
                    entry.bytes()?
                }
                Slot::Shared(_) | Slot::Vacant | Slot::Escrow(_) => {
                    return Err(Fault::InvalidState.into());
                }
            };
            for &byte in bytes {
                out.named_u8("byte", byte)?;
            }
            out.end()?;
        }
        out.end()
    }

    /// Restore in isolation. Guard every allocation until all fields have
    /// been validated. The table's deterministic capacity affects future
    /// fuel and memory charges, so recreate it without restoring padding.
    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        input.begin("buffers")?;
        let packed = input.named_u64("count")?;
        let count = packed & !(HAS_CAPACITY | HAS_SERIALS);
        let serials = packed & HAS_SERIALS != 0;
        if input.legacy_gc() && packed != count {
            return Err(SnapshotError::Invalid);
        }
        if u32::try_from(count.saturating_sub(1)).is_err() {
            return Err(SnapshotError::Invalid);
        }
        let issued = if serials {
            let n = input.named_u64("issued")?;
            if n <= count {
                return Err(SnapshotError::Invalid);
            }
            n
        } else {
            count
        };
        let count = usize::try_from(count).map_err(|_| SnapshotError::Invalid)?;
        if count == 0 {
            if packed & HAS_CAPACITY != 0 {
                return Err(SnapshotError::Invalid);
            }
            input.end()?;
            return Ok(Self {
                issued,
                ..Self::new()
            });
        }
        let minimum = count.checked_next_power_of_two().ok_or(Fault::Overflow)?;
        let capacity = if packed & HAS_CAPACITY == 0 {
            minimum
        } else {
            let capacity = input.named_size("capacity")?;
            if !capacity.is_power_of_two()
                || capacity <= minimum
                || u32::try_from(capacity.saturating_sub(1)).is_err()
            {
                return Err(SnapshotError::Invalid);
            }
            capacity
        };
        let mut headers = count
            .checked_mul(Buffer::MIN_SNAPSHOT_BYTES)
            .ok_or(Fault::Overflow)?;
        input.require_remaining(headers)?;
        if input.legacy_mirrors() {
            input.reprice_store::<Slot<H::BufferBytes, bool>, BufferSlot<H::BufferBytes>>(
                budget, capacity,
            )?;
        } else if input.legacy_gc() {
            input.reprice_store::<Slot<H::BufferBytes>, BufferSlot<H::BufferBytes>>(
                budget, capacity,
            )?;
        } else {
            input.require_store::<BufferSlot<H::BufferBytes>>(budget, capacity)?;
        }
        input.check()?;
        let (buffer, mut memory) =
            pin!(budget.storage(host, capacity, || host.buffer_slots(capacity))).await?;
        let mut slots = Storage::accepted(buffer, capacity);
        Self::initialize_slots(host, &mut memory, &mut slots)?;
        let mut incomplete = 0usize;
        let mut minimum_serial = 0u64;
        for index in 0..count {
            input.begin("buffer")?;
            let id = BufferId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
            let serial = if serials {
                input.named_u64("serial")?
            } else {
                u64::from(id.index())
            };
            if serial < minimum_serial || serial >= issued {
                return Err(SnapshotError::Invalid);
            }
            minimum_serial = serial.checked_add(1).ok_or(Fault::Overflow)?;
            slots.write()?.get_mut(index).ok_or(Fault::Capacity)?.1 = serial;
            let shape = Buffer::read_snapshot(input)?;
            if !Self::addressable(shape) {
                memory.check(host)?;
                return Err(Fault::Overflow.into());
            }
            headers = headers
                .checked_sub(Buffer::MIN_SNAPSHOT_BYTES)
                .ok_or(Fault::Overflow)?;
            let tag = if shape.is_shared() {
                input.named_u8("sharing")?
            } else {
                0
            };
            if tag == 1 {
                let token = SharedToken::new(input.named_u64("token")?);
                let waiters = if input.named_flag("has_waiters")? {
                    Some(input.named_size("waiter_capacity")?)
                } else {
                    None
                };
                let bytes = SharedMemory::bytes(shape, waiters)?;
                input.require_remaining(headers)?;
                input.require_memory(&memory, bytes)?;
                memory.grow(host, bytes)?;
                let slot = slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
                slot.0 = Slot::Escrow(Escrow {
                    token,
                    shape,
                    waiters,
                });
                input.end()?;
                continue;
            }
            let first = match tag {
                0 => None,
                FIXED_SHARED | MIRRORED_SHARED if shape.is_fixed_length() => {
                    let first = input.named_size("first")?;
                    if first > shape.byte_length() {
                        return Err(SnapshotError::Invalid);
                    }
                    if first < shape.byte_length() {
                        incomplete = incomplete.checked_add(1).ok_or(Fault::Overflow)?;
                    }
                    Some(first)
                }
                3 if shape.is_fixed_length() => {
                    let owner = BufferId(input.named_u32("owner_id")?);
                    let base = owner
                        .slot::<H::Error>(index)
                        .map_err(|_| SnapshotError::Invalid)?;
                    let slice = slots.read()?;
                    let Slot::Fixed(base_slot) = &slice.get(base).ok_or(Fault::Capacity)?.0 else {
                        return Err(SnapshotError::Invalid);
                    };
                    let previous = if base_slot.last == owner {
                        base_slot.first
                    } else {
                        let previous = base_slot.last.slot(index)?;
                        let Slot::Prefix { shape, .. } =
                            &slice.get(previous).ok_or(Fault::Capacity)?.0
                        else {
                            return Err(SnapshotError::Invalid);
                        };
                        shape.byte_length()
                    };
                    let len = shape.byte_length();
                    if len < previous || len > base_slot.length {
                        return Err(SnapshotError::Invalid);
                    }
                    if len == base_slot.length && previous < len {
                        incomplete = incomplete.checked_sub(1).ok_or(SnapshotError::Invalid)?;
                    }
                    let slice = slots.write()?;
                    let Slot::Fixed(base_slot) = &mut slice.get_mut(base).ok_or(Fault::Capacity)?.0
                    else {
                        return Err(Fault::InvalidState.into());
                    };
                    base_slot.last = id;
                    slice.get_mut(index).ok_or(Fault::Capacity)?.0 = Slot::Prefix { owner, shape };
                    input.end()?;
                    continue;
                }
                _ => return Err(SnapshotRecordError::Flag.into()),
            };
            let mirror = if tag == MIRRORED_SHARED {
                if input.legacy_mirrors() {
                    return Err(SnapshotError::Invalid);
                }
                Mirror::read_snapshot(input)?
            } else if shape.is_protected() {
                if input.legacy_mirrors() {
                    Mirror::Protected
                } else if input.requires_mirror_owner() || input.named_flag("has_memory")? {
                    Mirror::read_snapshot(input)?
                } else {
                    Mirror::Protected
                }
            } else {
                Mirror::Unbound
            };
            input.require_remaining(
                headers
                    .checked_add(shape.byte_length())
                    .ok_or(Fault::Overflow)?,
            )?;
            input.require_memory(&memory, shape.byte_length())?;
            let mut entry = pin!(Self::allocate(host, &mut memory, shape)).await?;
            for byte in entry.bytes_mut()? {
                *byte = input.named_u8("byte")?;
            }
            input.end()?;
            let slot = slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
            slot.0 = match first {
                Some(first) => Slot::Fixed(Fixed {
                    mirror,
                    first,
                    length: shape.byte_length(),
                    last: id,
                    data: entry.data,
                }),
                None => {
                    entry.mirror = mirror;
                    Slot::Local(entry)
                }
            };
        }
        input.end()?;
        if incomplete != 0 {
            return Err(SnapshotError::Invalid);
        }
        memory.check(host)?;
        memory.keep();
        Ok(Self {
            slots,
            count,
            issued,
        })
    }

    /// Validate views against the saved length before contacting the host.
    /// An escrowed block cannot back a saved local wait registration.
    pub fn snapshot_shape(&self, id: BufferId) -> Result<(Buffer, bool), Fault<H::Error>> {
        match self.slot(id)? {
            Slot::Escrow(record) => Ok((record.shape, true)),
            Slot::Local(_) | Slot::Fixed(_) | Slot::Prefix { .. } => Ok((self.get(id)?.0, false)),
            Slot::Shared(_) | Slot::Vacant => Err(Fault::InvalidState),
        }
    }

    /// Finalize a staged restore only after validating all records, live
    /// charges and EOF. Discard the entire staged instance on failure.
    pub fn authorize_shared(
        &mut self,
        host: &H,
        budget: &mut Budget,
    ) -> Result<(), Fault<H::Error>> {
        for index in 0..self.count {
            budget.check(host)?;
            let id = BufferId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
            let slot = self.slot_mut(id)?;
            if let Slot::Escrow(record) = slot {
                let key = host.authorize_shared(record.token).map_err(Fault::Host)?;
                budget.check(host)?;
                let key = key.ok_or(Fault::MissingCapability(Capability::SharedMemory))?;
                let memory = host.shared_memory(key);
                budget.check(host)?;
                let memory = memory.ok_or(Fault::MissingCapability(Capability::SharedMemory))?;
                let token = host.escrow_shared(key).map_err(Fault::Host)?;
                budget.check(host)?;
                if token != Some(record.token) {
                    return Err(Fault::MissingCapability(Capability::SharedMemory));
                }
                if memory.waiter_capacity() != record.waiters {
                    return Err(Fault::SharedBinding(BindingError::Incompatible));
                }
                let (grant, _) =
                    Grant::bind(key, memory, record.shape).map_err(|e| match e.reason() {
                        Ok(reason) => Fault::SharedBinding(reason),
                        Err(fault) => fault,
                    })?;
                grant.resolve(host.shared_memory(key))?;
                *slot = Slot::Shared(grant);
            }
        }
        budget.check(host)
    }

    pub fn shared<'h, E>(&self, host: &'h H, id: BufferId) -> Result<Option<Block<'h>>, Fault<E>> {
        match self.slot(id)? {
            Slot::Local(_) | Slot::Fixed(_) | Slot::Prefix { .. } => Ok(None),
            Slot::Shared(grant) => Ok(Some(grant.resolve(host.shared_memory(grant.key()))?)),
            Slot::Vacant | Slot::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    /// Stable local identity for matching isolated atomic waiters. This
    /// returns no grant and does not resolve external registry keys.
    pub fn owner(&self, id: BufferId) -> Result<BufferId, Fault<H::Error>> {
        if let Slot::Prefix { owner, .. } = self.slot(id)? {
            return Ok(*owner);
        }
        Ok(id)
    }

    fn slot<E>(&self, id: BufferId) -> Result<&Slot<H::BufferBytes>, Fault<E>> {
        let index = id.slot(self.count)?;
        let slot = self.slots.read()?.get(index).ok_or(Fault::Capacity)?;
        Ok(&slot.0)
    }

    fn slot_mut<E>(&mut self, id: BufferId) -> Result<&mut Slot<H::BufferBytes>, Fault<E>> {
        let index = id.slot(self.count)?;
        let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
        Ok(&mut slot.0)
    }

    /// No mutable access to a published immutable block. Fresh buffers
    /// and snapshot data are initialized in isolation before publication.
    fn entry_mut(&mut self, id: BufferId) -> Result<&mut Entry<H::BufferBytes>, Fault<H::Error>> {
        let entry = match self.slot_mut(id)? {
            Slot::Local(entry) => entry,
            Slot::Shared(_) | Slot::Fixed(_) | Slot::Prefix { .. } => {
                return Err(Fault::Unsupported);
            }
            Slot::Vacant | Slot::Escrow(_) => return Err(Fault::InvalidState),
        };
        if entry.shape.is_immutable() {
            return Err(Fault::InvalidState);
        }
        Ok(entry)
    }

    fn initialize_slots(
        host: &H,
        budget: &mut Budget,
        slots: &mut Storage<H::BufferSlots>,
    ) -> Result<(), Fault<H::Error>> {
        for slot in slots.write()? {
            budget.check(host)?;
            *slot = BufferSlot::default();
        }
        Ok(())
    }

    async fn allocate(
        host: &H,
        memory: &mut Reservation<'_>,
        shape: Buffer,
    ) -> Result<Entry<H::BufferBytes>, Fault<H::Error>> {
        let length = shape.byte_length();
        let data = if length == 0 {
            None
        } else {
            Some(pin!(memory.extend_storage(host, length, || host.buffer_bytes(length))).await?)
        };
        Ok(Entry {
            shape,
            data,
            mirror: Mirror::Unbound,
        })
    }
}

impl<H: BufferHost> Default for Buffers<H> {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct BufferId(u32);

impl BufferId {
    pub const fn new(index: u32) -> Self {
        Self(index)
    }

    pub const fn index(self) -> u32 {
        self.0
    }

    pub fn gc(&mut self, gc: &mut Gc<'_>) -> GcResult {
        self.0 = gc.index(Space::Buffer, self.0)?;
        Ok(())
    }

    fn slot<E>(self, count: usize) -> Result<usize, Fault<E>> {
        let index = usize::try_from(self.0).map_err(|_| Fault::Overflow)?;
        if index >= count {
            return Err(Fault::InvalidState);
        }
        Ok(index)
    }
}

/// Complete any heap writes using an unpublished batch. Commit the batch
/// immediately after the buffer commits, with no intervening guest call.
#[must_use]
pub struct Prepared<'a, H: BufferHost> {
    buffers: &'a mut Buffers<H>,
    host: &'a H,
    id: BufferId,
    entry: Entry<H::BufferBytes>,
    growth: Option<Storage<H::BufferSlots>>,
    memory: Reservation<'a>,
}

impl<H: BufferHost> Prepared<'_, H> {
    pub const fn id(&self) -> BufferId {
        self.id
    }

    pub fn budget(&mut self) -> &mut Budget {
        &mut self.memory
    }

    pub fn initialize<E>(
        mut self,
        write: impl FnOnce(&Buffers<H>, &mut [u8], &mut Budget) -> Result<(), E>,
    ) -> Result<Self, E>
    where
        E: From<Fault<H::Error>>,
    {
        write(self.buffers, self.entry.bytes_mut()?, &mut self.memory)?;
        Ok(self)
    }

    /// Keep the grant private across fuel waits. An interrupted initializer
    /// drops the unpublished buffer and its memory reservation.
    pub async fn initialize_async<E>(
        mut self,
        write: impl AsyncFnOnce(&Buffers<H>, &mut [u8], &mut Budget) -> Result<(), E>,
    ) -> Result<Self, E>
    where
        E: From<Fault<H::Error>>,
    {
        pin!(write(
            self.buffers,
            self.entry.bytes_mut()?,
            &mut self.memory
        ))
        .await?;
        Ok(self)
    }

    pub fn commit(self) -> Result<BufferId, Fault<H::Error>> {
        self.publish(None)
    }

    /// Copy the original bytes, zero any extension, then publish the new
    /// identity and detach the old one as one transaction.
    pub fn commit_transfer(
        mut self,
        source: BufferId,
        mode: Transfer,
    ) -> Result<BufferId, Fault<H::Error>> {
        let (original, bytes) = self.buffers.get(source)?;
        let length = self.entry.shape.byte_length();
        if original.transferred(Some(length), mode) != Ok(self.entry.shape) {
            return Err(Fault::InvalidState);
        }
        self.memory.charge(self.host, Resource::Fuel, length)?;
        self.entry
            .copy_from(self.host, &mut self.memory, bytes)
            .map_err(Fault::widen)?;
        self.publish(Some(source))
    }

    fn publish(mut self, detach: Option<BufferId>) -> Result<BufferId, Fault<H::Error>> {
        let count = self.buffers.count.checked_add(1).ok_or(Fault::Overflow)?;
        let serial = self.buffers.issued;
        let issued = serial.checked_add(1).ok_or(Fault::Overflow)?;
        let old = self.buffers.slots.write()?;
        if let Some(mut replacement) = self.growth {
            let next = replacement
                .write()?
                .get_mut(..count)
                .ok_or(Fault::Capacity)?;
            // Entries own host buffers. Relocate them without cloning and
            // undo a partial move if cancellation or validation fails.
            let mut moved = 0_usize;
            let result = (|| {
                for (before, after) in old.iter_mut().zip(next.iter_mut()) {
                    self.memory.check(self.host)?;
                    moved = moved.checked_add(1).ok_or(Fault::Overflow)?;
                    swap(before, after);
                }
                self.memory.check(self.host)?;
                self.entry
                    .install(&mut self.memory, next, detach, size_of_val(old), serial)
            })();
            if let Err(error) = result {
                for (before, after) in old.iter_mut().zip(next).take(moved) {
                    swap(before, after);
                }
                return Err(error);
            }
            self.buffers.slots = replacement;
        } else {
            let next = old.get_mut(..count).ok_or(Fault::Capacity)?;
            self.memory.check(self.host)?;
            self.entry
                .install(&mut self.memory, next, detach, 0, serial)?;
        }
        self.buffers.count = count;
        self.buffers.issued = issued;
        self.memory.keep();
        Ok(self.id)
    }
}

/// Initialize host storage using `Default`. Slots cannot be cloned.
pub struct BufferSlot<B>(Slot<B>, u64);

impl<B> Default for BufferSlot<B> {
    fn default() -> Self {
        Self(Slot::Vacant, 0)
    }
}

enum Slot<B, M = Mirror> {
    Vacant,
    Local(Entry<B, M>),
    Fixed(Fixed<B, M>),
    Prefix { owner: BufferId, shape: Buffer },
    Shared(Grant),
    Escrow(Escrow),
}

/// Extending a mirrored shared prefix requires its native owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedPrefix<T> {
    Local(T),
    Mirror(T, MemoryId),
}

/// Only the memory that initialized a block may publish or refresh it.
/// An unpublished local write survives both aliasing and snapshot restore.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Mirror {
    Unbound,
    // A pre-v32 detach key is not permission to initialize or release a mirror.
    Protected,
    Clean(MemoryId),
    Dirty(MemoryId),
}

impl Mirror {
    fn transfer<B, E>(
        &mut self,
        memory: MemoryId,
        data: &mut Option<B>,
        length: usize,
        transfer: MirrorTransfer<'_>,
    ) -> Result<(), Fault<E>>
    where
        B: AsMut<[u8]>,
    {
        let local = match data {
            Some(data) => data.as_mut(),
            None => &mut [],
        };
        if local.len() != length {
            return Err(Fault::Capacity);
        }
        match transfer {
            MirrorTransfer::Initialize(source) => {
                if *self != Self::Unbound || source.len() != length {
                    return Err(Fault::InvalidState);
                }
                local.copy_from_slice(source);
            }
            MirrorTransfer::Refresh { source, modified } => {
                if *self != Self::Clean(memory) || source.len() != length {
                    return Err(Fault::InvalidState);
                }
                let from = source.get(modified.clone()).ok_or(Fault::Capacity)?;
                let to = local.get_mut(modified).ok_or(Fault::Capacity)?;
                to.copy_from_slice(from);
            }
            MirrorTransfer::Publish(target) => {
                if target.len() != length {
                    return Err(Fault::InvalidState);
                }
                if *self == Self::Dirty(memory) {
                    target.copy_from_slice(local);
                } else if *self != Self::Clean(memory) {
                    return Err(Fault::InvalidState);
                }
            }
        }
        *self = Self::Clean(memory);
        Ok(())
    }

    const fn invalidate(&mut self) {
        if let Self::Clean(memory) = *self {
            *self = Self::Dirty(memory);
        }
    }

    fn write_snapshot<H, W>(
        self,
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        match self {
            Self::Unbound | Self::Protected => Err(SnapshotError::Invalid),
            Self::Clean(memory) | Self::Dirty(memory) => {
                out.named_size("memory_id", memory.0)?;
                out.named_flag("dirty", matches!(self, Self::Dirty(_)))
            }
        }
    }

    fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let memory = MemoryId(input.named_size("memory_id")?);
        Ok(if input.named_flag("dirty")? {
            Self::Dirty(memory)
        } else {
            Self::Clean(memory)
        })
    }
}

struct Fixed<B, M = Mirror> {
    mirror: M,
    first: usize,
    length: usize,
    last: BufferId,
    data: Option<B>,
}

impl<B: AsRef<[u8]>> Fixed<B> {
    fn bytes<E>(&self) -> Result<&[u8], Fault<E>> {
        let bytes = match &self.data {
            Some(data) => data.as_ref(),
            None => &[],
        };
        if bytes.len() != self.length {
            return Err(Fault::Capacity);
        }
        Ok(bytes)
    }

    fn view<E>(&self, shape: Buffer) -> Result<(Buffer, &[u8]), Fault<E>> {
        let bytes = self
            .bytes()?
            .get(..shape.byte_length())
            .ok_or(Fault::Capacity)?;
        Ok((shape, bytes))
    }
}

struct Escrow {
    token: SharedToken,
    shape: Buffer,
    waiters: Option<usize>,
}

/// Opaque snapshot identity for one external block. Carries no grant.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SharedToken(u64);

impl SharedToken {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn get(self) -> u64 {
        self.0
    }
}

struct Entry<B, M = Mirror> {
    mirror: M,
    shape: Buffer,
    data: Option<B>,
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Entry<B> {
    fn bytes<E>(&self) -> Result<&[u8], Fault<E>> {
        let bytes = match &self.data {
            Some(data) => data.as_ref(),
            None => &[],
        };
        if bytes.len() != self.shape.byte_length() {
            return Err(Fault::Capacity);
        }
        Ok(bytes)
    }

    fn bytes_mut<E>(&mut self) -> Result<&mut [u8], Fault<E>> {
        let bytes = match &mut self.data {
            Some(data) => data.as_mut(),
            None => &mut [],
        };
        if bytes.len() != self.shape.byte_length() {
            return Err(Fault::Capacity);
        }
        self.mirror.invalidate();
        Ok(bytes)
    }

    fn copy_from(
        &mut self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        source: &[u8],
    ) -> Result<(), Fault<Infallible>> {
        copy_and_zero(signal, budget, source, self.bytes_mut()?).map_err(Stop::fault)
    }

    fn install<E>(
        self,
        budget: &mut Budget,
        slots: &mut [BufferSlot<B>],
        detach: Option<BufferId>,
        old_table_bytes: usize,
        serial: u64,
    ) -> Result<(), Fault<E>> {
        let (vacant, previous) = slots.split_last_mut().ok_or(Fault::Capacity)?;
        if let Some(id) = detach {
            let index = id.slot(previous.len())?;
            let Slot::Local(old) = &mut previous.get_mut(index).ok_or(Fault::Capacity)?.0 else {
                return Err(Fault::InvalidState);
            };
            old.detach(budget, old_table_bytes)?;
        } else {
            budget.release(Resource::MemoryBytes, old_table_bytes)?;
        }
        *vacant = BufferSlot(Slot::Local(self), serial);
        Ok(())
    }

    fn unprotected<E>(&self, memory: MemoryId) -> Result<Buffer, Fault<E>> {
        if !self.shape.is_protected() || self.mirror != Mirror::Clean(memory) {
            return Err(Fault::InvalidState);
        }
        self.shape.protect(false).map_err(|_| Fault::InvalidState)
    }

    fn detach<E>(&mut self, budget: &mut Budget, old_table_bytes: usize) -> Result<(), Fault<E>> {
        let detached = self.shape.detached().map_err(|_| Fault::InvalidState)?;
        let bytes = old_table_bytes
            .checked_add(self.shape.byte_length())
            .ok_or(Fault::Overflow)?;
        budget.release(Resource::MemoryBytes, bytes)?;
        self.shape = detached;
        self.data = None;
        Ok(())
    }
}

fn fixed_shape<E>(length: usize) -> Result<Buffer, Fault<E>> {
    Buffer::shared(length, None).map_err(|_| Fault::InvalidState)
}

// Work is charged before allocation. Check cancellation during large copies.
fn copy_and_zero(
    signal: &impl Cancellation,
    budget: &mut Budget,
    source: &[u8],
    target: &mut [u8],
) -> Result<(), Stop> {
    let mut input = source.iter();
    for chunk in target.chunks_mut(1024) {
        budget.poll(signal)?;
        for byte in chunk {
            *byte = input.next().copied().unwrap_or(0);
        }
    }
    Ok(())
}
