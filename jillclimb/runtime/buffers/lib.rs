//! Realm-local ownership of `ArrayBuffer` storage. Views share a buffer
//! identity and obtain a fresh witness for each access. Explicit host grants
//! route all accesses to a shared data block without exposing a byte slice.

#![no_std]

use core::convert::Infallible;
use core::future::ready;
use core::mem::{size_of_val, swap};
use core::num::NonZeroUsize;
use core::ops::Range;
use core::pin::pin;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize};

use climb_buffer_bytes::Bytes;
use climb_identity::Identity;
use jillclimb_gc::{Gc, Result as GcResult, Space};
use jillclimb_heap_storage::Metered;
use jillclimb_policy::{
    Account, Budget, Cancellation, Capability, Fault, Host, Reservation, Resource, Stop, live,
};
use jillclimb_shared_lane::Lane;
use jillclimb_shared_memory::{Block, Grant};
use jillclimb_shared_wait::{Place, WaitBlock, WaitQueue, WaitSignal, WaitSlot};
use jillclimb_snapshot::{
    CompletedRestore, Decoder, Encoder, Reader, SnapshotError, SnapshotRecordError, Writer,
};
use jillclimb_typed_array::{Buffer, Transfer};

pub use climb_buffer_bytes::{LocalWrite, unbound};
pub use climb_mirror::{MemoryId, MirrorId, MirrorTransfer, ObsoleteMirror};
pub use jillclimb_shared_memory::{
    BindError, BindingError, Resized, SharedBlocks, SharedError, SharedId, SharedMemory,
};

const HAS_CAPACITY: u64 = 1 << 63;
const HAS_SERIALS: u64 = 1 << 62;
const FIXED_SHARED: u8 = 2;
const MIRRORED_SHARED: u8 = 4;

/// Only completing a local mirror transfer can acquire its detach key.
pub type Mirror<'a> = climb_buffer_bytes::Mirror<'a, Buffer>;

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

    /// Return the retained block and its permanent token. Export and restore
    /// compare the retained block with the live lookup. Use one token for
    /// all aliases and never recycle it. Retain the entry while any
    /// checkpoint can reopen it. Keep the block alive for all live grants.
    /// The host handles cleanup even after failed exports and restores.
    /// This bounded lookup must not perform I/O or change the registry.
    fn escrow_shared(&self, _key: SharedId) -> Result<Option<SharedEscrow<'_>>, Self::Error> {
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
    owner: Option<Identity>,
    slots: Metered<H::BufferSlots>,
    count: usize,
    issued: u64,
    bank: Option<Bank>,
}

/// Keep buffer IDs and their fixed-prefix links stable until the same
/// trace has assigned dense indices and returned the dead allocations.
#[must_use]
pub struct BufferTrace<'a, H: BufferHost> {
    buffers: &'a mut Buffers<H>,
    key: jillclimb_gc::TraceKey,
}

impl<H: BufferHost> BufferTrace<'_, H> {
    pub fn visit(&self, id: u32, gc: &mut Gc<'_>) -> GcResult {
        // Marking can fail without retiring the realm. Do not acquire
        // a writable view or rewrite live links until the plan is complete.
        self.key.visit(id, gc, |gc| {
            let slot = self.buffers.slot(BufferId(id))?;
            gc.poll()?;
            let mut target = match slot {
                Slot::Fixed(base) => base.last,
                Slot::Prefix { owner, .. } => *owner,
                Slot::Local(_) | Slot::Shared(..) => return Ok(()),
                Slot::Escrow(_) => return Err(Fault::InvalidState),
            };
            target.gc(gc)
        })
    }

    pub fn compact(self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        if !self.key.planned(gc) {
            return Err(Fault::InvalidState);
        }
        self.buffers.relocate(gc, budget)
    }
}

impl<H: BufferHost> Buffers<H> {
    pub const fn new() -> Self {
        Self {
            slots: Metered::empty(),
            count: 0,
            issued: 0,
            bank: None,
            owner: None,
        }
    }

    pub const fn gc_len(&self) -> GcResult<usize> {
        Ok(self.count)
    }

    pub fn gc_trace(&mut self, gc: &mut Gc<'_>) -> GcResult<BufferTrace<'_, H>> {
        let key = gc.bind(Space::Buffer, self.count)?;
        Ok(BufferTrace { buffers: self, key })
    }

    fn relocate(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> GcResult {
        let slots = self.slots.write_funded(gc.cancellation(), budget)?;
        let mut count = 0usize;
        for index in 0..self.count {
            gc.check()?;
            let id = BufferId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
            let (previous, rest) = slots.split_at_mut_checked(index).ok_or(Fault::Capacity)?;
            let row = rest.first_mut().ok_or(Fault::Capacity)?;
            let slot = row.edit(id, self.bank)?;
            if let Some(mapped) = gc.mapped(Space::Buffer, id.index())? {
                if usize::try_from(mapped).map_err(|_| Fault::Overflow)? != count {
                    return Err(Fault::InvalidState);
                }
                slot.visit(gc)?;
                if count != index {
                    let destination = previous.get_mut(count).ok_or(Fault::Capacity)?.vacant()?;
                    slot.relocate(BufferId(mapped))?;
                    swap(row, destination.slot);
                }
                count = count.checked_add(1).ok_or(Fault::Overflow)?;
            } else {
                let bytes = match slot {
                    Slot::Local(entry) => entry.shape.byte_length(),
                    Slot::Fixed(base) => base.length,
                    Slot::Prefix { .. } => 0,
                    Slot::Shared(_, grant, _) => grant.bytes(),
                    Slot::Escrow(_) => return Err(Fault::InvalidState),
                };
                budget.release(live::MemoryBytes, bytes)?;
                *row = BufferSlot::default();
            }
        }
        self.count = count;
        if count == 0 {
            budget.release(live::MemoryBytes, size_of_val(slots))?;
            self.slots = Metered::empty();
        }
        Ok(())
    }

    /// A growable block must be addressable up to its declared maximum.
    /// Detached buffers keep historical view bounds but own no data block.
    pub const fn addressable(shape: Buffer) -> bool {
        shape.max_byte_length() <= H::ADDRESSABLE_BYTES
    }

    /// Validate the account before a metered operation on this table.
    pub fn check_payer<E>(&self, budget: &Budget) -> Result<(), Fault<E>> {
        self.slots.check_payer(budget)
    }

    /// An empty, unallocated table has no retained section to identify.
    pub fn check_receiver<R>(
        &self,
        input: &Decoder<'_, H, R>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        if self
            .slots
            .payer()
            .is_some_and(|account| !input.is_receiver(account))
        {
            return Err(SnapshotError::Invalid);
        }
        Ok(())
    }

    /// Resolve only committed slots, including detached identities.
    pub fn id_at(&self, index: u32) -> Option<BufferId> {
        (usize::try_from(index).ok()? < self.count).then_some(BufferId(index))
    }

    /// Capture the current source after any observable length conversion.
    /// The exclusive borrow prevents resizing or detaching it before commit.
    pub fn transfer<'a>(
        &'a mut self,
        host: &'a H,
        source: BufferId,
        length: Option<usize>,
        mode: Transfer,
    ) -> Result<TransferPlan<'a, H>, TransferError<H::Error>> {
        let shape = self
            .shape(host, source)
            .map_err(TransferError::Fault)?
            .transferred(length, mode)
            .map_err(TransferError::Shape)?;
        Ok(TransferPlan {
            buffers: self,
            host,
            source,
            shape,
        })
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
        if !Self::addressable(shape) {
            budget.check(host)?;
            return Err(Fault::Overflow);
        }
        self.check_payer(budget)?;
        let id = BufferId(u32::try_from(self.count).map_err(|_| Fault::Overflow)?);
        let mut memory = budget.reserve(host, live::MemoryBytes, 0)?;
        let growth = if self.count == self.slots.capacity() {
            let capacity = self
                .count
                .checked_add(1)
                .and_then(usize::checked_next_power_of_two)
                .ok_or(Fault::Overflow)?;
            memory.charge_fuel(host, capacity).await?;
            let mut slots =
                pin!(Metered::extend(host, &mut memory, capacity, || host.buffer_slots(capacity)))
                    .await?;
            Self::initialize_slots(host, &mut memory, &mut slots)?;
            Some(slots)
        } else {
            None
        };
        memory.charge_fuel(host, shape.byte_length()).await?;
        let bank = match self.bank {
            Some(bank) => bank,
            None => Bank::issue()?,
        };
        let mut entry = pin!(Self::allocate(host, &mut memory, bank, id, shape)).await?;
        entry
            .copy_from(host, &mut memory, source)
            .map_err(Fault::widen)?;
        Ok(Prepared {
            buffers: self,
            host,
            memory,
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
        self.check_payer(budget)?;
        budget.fuel(host, 1).await.map_err(Stop::fault)?;
        let slot = self.slot_mut(id)?;
        let entry = match slot {
            Slot::Local(entry) => entry,
            Slot::Shared(..) | Slot::Fixed(_) | Slot::Prefix { .. } => {
                return Err(BindError::AlreadyBound);
            }
            Slot::Escrow(_) => return Err(Fault::InvalidState.into()),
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
        let memory = budget
            .reserve_live(host, live::MemoryBytes, size)
            .map_err(Stop::fault)?;
        let bank = entry.bank;
        memory.replace_storage(slot, Slot::Shared(id, grant, bank), bytes)?;
        Ok(())
    }

    /// Pin a fixed, isolated shared buffer to the realm. On growth, keep
    /// the original identity as the sole owner of the largest allocation.
    /// All subsequent identities refer directly to that owner, so accessing
    /// even the oldest view takes constant time after repeated growth.
    /// Keep the payer and both identities borrowed through the prefix charge.
    pub async fn bind_local_shared(
        &mut self,
        host: &H,
        budget: &mut Budget,
        previous: Option<BufferId>,
        new: BufferId,
    ) -> Result<(), Fault<H::Error>> {
        self.bind_prefix(host, budget, previous.map(SharedPrefix::Local), new)
            .await
    }

    pub async fn bind_prefix(
        &mut self,
        host: &H,
        budget: &mut Budget,
        previous: Option<SharedPrefix<BufferId>>,
        new: BufferId,
    ) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        self.check_payer(budget)?;
        let Slot::Local(entry) = self.slot(new)? else {
            return Err(Fault::InvalidState);
        };
        if !entry.shape.is_shared() || !entry.shape.is_fixed_length() {
            return Err(Fault::InvalidState);
        }
        let length = entry.bytes()?.len();
        let shape = entry.shape;
        let Some(previous) = previous else {
            let slot = self.slot_mut(new)?;
            let Slot::Local(entry) = slot else {
                return Err(Fault::InvalidState);
            };
            if entry.shape != shape {
                return Err(Fault::InvalidState);
            }
            budget.check(host)?;
            *slot = Slot::Fixed(Fixed {
                bank: entry.bank,
                first: length,
                length,
                last: new,
                data: entry.data.take(new),
                memory: None,
            });
            return Ok(());
        };
        // Only the current local alias can authorize work. Never resolve
        // an external grant or park on a stale prefix.
        let (previous, expected) = match previous {
            SharedPrefix::Local(id) => (id, None),
            SharedPrefix::Mirror(id, memory) => (id, Some(memory)),
        };
        let owner = self.owner(previous)?;
        let Slot::Fixed(base) = self.slot(owner)? else {
            return Err(Fault::InvalidState);
        };
        if base.memory != expected
            || (expected.is_some() && base.data.dirty())
            || previous != base.last
            || new.index() <= previous.index()
            || length < base.length
        {
            return Err(Fault::InvalidState);
        }
        let paid = base.bytes()?.len();
        budget.charge_fuel(host, paid).await?;

        // Host storage may present a different view after a refill.
        let indices = [owner.slot(self.count)?, new.slot(self.count)?];
        let [base, target] = self
            .slots
            .write()?
            .get_disjoint_mut(indices)
            .map_err(|_| Fault::InvalidState)?;
        // A moving heap may issue more serials than a native view can
        // identify. Validate the new pair before retiring the old prefix.
        if expected.is_some() {
            base.mirror_id(target)?;
        }
        let target = target.edit(new, self.bank)?;
        let (Slot::Fixed(fixed), Slot::Local(entry)) = (base.edit(owner, self.bank)?, &mut *target)
        else {
            return Err(Fault::InvalidState);
        };
        if fixed.memory != expected
            || (expected.is_some() && fixed.data.dirty())
            || previous != fixed.last
            || entry.shape != shape
        {
            return Err(Fault::InvalidState);
        }
        let source = fixed.bytes()?;
        if source.len() != paid {
            return Err(Fault::InvalidState);
        }
        let prefix = entry
            .data
            .prepare_write(length)
            .and_then(|bytes| bytes.narrow(0..paid))
            .map_err(|_| Fault::Capacity)?;
        budget.check(host)?;
        budget.release(live::MemoryBytes, paid)?;
        prefix.into_mut().copy_from_slice(source);
        fixed.length = length;
        fixed.last = new;
        let retired = core::mem::replace(&mut fixed.data, entry.data.take(owner));
        if expected.is_some() {
            // All older writes were acknowledged before copying this prefix.
            // The owner will refresh the new view, including its suffix.
            fixed.data.restore_clean();
        }
        *target = Slot::Prefix {
            bank: entry.bank,
            id: new,
            owner,
            shape: entry.shape,
        };
        drop(retired);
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
        self.check_payer(budget)?;
        if matches!(self.slot(id)?, Slot::Shared(..)) {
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
        let mut memory = budget.reserve(host, live::MemoryBytes, 0)?;
        memory.charge_fuel(host, shape.byte_length()).await?;
        let bank = self.bank.ok_or(Fault::InvalidState)?;
        let mut entry = pin!(Self::allocate(host, &mut memory, bank, id, shape)).await?;
        let old = self.entry_mut(id)?;
        entry
            .copy_from(host, &mut memory, old.bytes()?)
            .map_err(Fault::widen)?;
        old.replace(host, memory, original, entry)?;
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
        self.check_payer(budget)?;
        let original = self.get(id)?.0;
        if original.is_detached() || original.is_immutable() {
            return Err(Fault::InvalidState);
        }
        budget.charge_fuel(host, original.byte_length()).await?;
        let mut memory = budget.reserve(host, live::MemoryBytes, 0)?;
        let bank = self.bank.ok_or(Fault::InvalidState)?;
        let mut replacement = pin!(Self::allocate(host, &mut memory, bank, id, original)).await?;
        let bytes = replacement.bytes_mut()?;
        copy_and_zero(host, &mut memory, self.get(id)?.1, bytes).map_err(Stop::fault)?;
        let result = pin!(write(self, bytes, &mut memory)).await?;
        if matches!(self.slot(id)?, Slot::Fixed(_) | Slot::Prefix { .. }) {
            // An older wrapper can only overwrite its own visible prefix.
            memory.charge_fuel(host, bytes.len()).await?;
            let destination = self.destination(id)?.1;
            if destination.byte_length() != bytes.len() {
                return Err(Fault::Capacity);
            }
            memory.check(host)?;
            for (dst, src) in destination.into_mut().iter_mut().zip(bytes) {
                *dst = *src;
            }
            return Ok(result);
        }
        let old = self.entry_mut(id)?;
        // The new allocation is dirty but remains bound to the same peer.
        replacement.memory = old.memory;
        old.replace(host, memory, original, replacement)?;
        Ok(result)
    }

    pub fn detach(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
    ) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
        self.check_payer(budget)?;
        self.entry_mut(id)?
            .detach(host, budget, Detach::Ordinary(0))
            .map(drop)
    }

    pub fn shape(&self, host: &H, id: BufferId) -> Result<Buffer, Fault<H::Error>> {
        Ok(self.live_shape(host, id)?.0)
    }

    /// Return a checked local registry key only for externally shared storage.
    pub fn shared_id<E>(&self, host: &H, id: BufferId) -> Result<Option<SharedId>, Fault<E>> {
        match self.slot(id)? {
            Slot::Local(_) | Slot::Fixed(_) | Slot::Prefix { .. } => Ok(None),
            Slot::Shared(_, grant, _) => {
                grant.resolve(host.shared_memory(grant.key()))?;
                Ok(Some(grant.key()))
            }
            Slot::Escrow(_) => Err(Fault::InvalidState),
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

    /// Resolve the current grant at the commit point. Neither the lane,
    /// the underlying word, nor a future borrowing it may leave this call.
    pub fn with_atomic_destination<R>(
        &mut self,
        host: &H,
        id: BufferId,
        range: Range<usize>,
        commit: impl FnOnce(AtomicDestination<'_>) -> Result<R, Fault<H::Error>>,
    ) -> Result<R, Fault<H::Error>> {
        if let Some(block) = self.shared(host, id)? {
            return commit(AtomicDestination::Shared(block.lane(range)?));
        }
        let bytes = self
            .destination(id)?
            .1
            .narrow(range)
            .map_err(|_| Fault::Capacity)?;
        commit(AtomicDestination::Local(bytes))
    }

    pub fn wait_service<'h>(
        &self,
        host: &'h H,
        id: BufferId,
    ) -> Result<WaitService<'h>, Fault<Infallible>> {
        let Some(block) = self.shared(host, id)? else {
            return Ok(WaitService::Isolated);
        };
        Ok(match block.memory().waiters() {
            Some(queue) => WaitService::Shared(queue),
            None => WaitService::Disabled,
        })
    }

    /// Refresh the monitor location on every attempt. A place exposes
    /// no access to the lane outside the waiter service.
    pub fn wait_place<'h>(
        &self,
        host: &'h H,
        id: BufferId,
        range: Range<usize>,
    ) -> Result<Place<'h>, Fault<Infallible>> {
        self.shared(host, id)?
            .ok_or(Fault::MissingCapability(Capability::SharedMemory))?
            .waitable(range)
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
        self.check_payer(budget)?;
        if let Some(block) = self.shared(host, id)? {
            return block.write(host, budget, range, src).map_err(Fault::widen);
        }
        let bytes = self
            .destination(id)?
            .1
            .narrow(range)
            .map_err(|_| Fault::Capacity)?;
        if bytes.byte_length() != src.len() || src.len() > 8 {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        for (dst, byte) in bytes.into_mut().iter_mut().zip(src) {
            *dst = *byte;
        }
        Ok(())
    }

    /// Slice access is only possible for exclusive, realm-local storage.
    pub fn get(&self, id: BufferId) -> Result<(Buffer, &[u8]), Fault<H::Error>> {
        match self.slot(id)? {
            Slot::Local(entry) => Ok((entry.shape, entry.bytes()?)),
            Slot::Fixed(base) => base.view(fixed_shape(base.first)?),
            Slot::Prefix { owner, shape, .. } => {
                let Slot::Fixed(base) = self.slot(*owner)? else {
                    return Err(Fault::InvalidState);
                };
                base.view(*shape)
            }
            Slot::Shared(..) => Err(Fault::Unsupported),
            Slot::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    /// Consume a fixed mirror's detach key and backing store together.
    /// The embedding service must own this mirror.
    pub fn detach_mirror(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        expected: MirrorId,
    ) -> Result<(), Fault<H::Error>> {
        let row = self
            .slots
            .write_funded(host, budget)?
            .get_mut(id.slot(self.count)?)
            .ok_or(Fault::Capacity)?;
        if row.mirror_id(row)? != expected {
            return Err(Fault::InvalidState);
        }
        let Slot::Local(entry) = row.edit(id, self.bank)? else {
            return Err(Fault::InvalidState);
        };
        if entry.memory.is_some() {
            return Err(Fault::InvalidState);
        }
        entry.detach(host, budget, Detach::Mirror).map(drop)
    }

    /// Admit the actual writable slot before releasing the native peer.
    pub fn retirement<'a>(
        &'a mut self,
        host: &'a H,
        budget: &mut Budget,
        id: BufferId,
        obsolete: ObsoleteMirror<'_>,
    ) -> Result<BoundRetirement<'a, H>, Fault<H::Error>> {
        let payer = self.slots.payer().ok_or(Fault::InvalidState)?;
        let row = self
            .slots
            .write_funded(host, budget)?
            .get_mut(id.slot(self.count)?)
            .ok_or(Fault::Capacity)?;
        let view = row.mirror_id(row)?;
        let Slot::Local(entry) = row.edit(id, self.bank)? else {
            return Err(Fault::InvalidState);
        };
        // Writes after a refused detach belong to the superseded private
        // view. Publishing them here would overwrite completed native work.
        if !entry.shape.is_protected() || !obsolete.matches(entry.memory, view) {
            return Err(Fault::InvalidState);
        }
        Ok(BoundRetirement { entry, host, payer })
    }

    /// Borrow a fixed local buffer and its synchronization state together.
    pub fn mirror(
        &mut self,
        id: BufferId,
        shared: bool,
        len: usize,
    ) -> Result<Mirror<'_>, Fault<H::Error>> {
        let guard = self.bound_mirror(id, shared, len)?;
        climb_buffer_bytes::unbound(guard).ok_or(Fault::InvalidState)
    }

    pub fn mirror_id(&self, id: BufferId) -> Result<MirrorId, Fault<H::Error>> {
        Ok(Self::mirror_identity(self.slots.read()?, self.bank, self.count, id)?.1)
    }

    // Native bindings outlive collections. Resolve both birth serials on
    // the same host view that admits the owner and any prefix alias.
    fn mirror_identity(
        slots: &[BufferSlot<H::BufferBytes>],
        bank: Option<Bank>,
        count: usize,
        id: BufferId,
    ) -> Result<(BufferId, MirrorId), Fault<H::Error>> {
        let view = slots.get(id.slot(count)?).ok_or(Fault::Capacity)?;
        let owner = if let Slot::Prefix { owner, .. } = view.read(id, bank)? {
            *owner
        } else {
            id
        };
        let base = slots.get(owner.slot(count)?).ok_or(Fault::Capacity)?;
        base.read(owner, bank)?;
        Ok((owner, base.mirror_id(view)?))
    }

    /// Admit the owner, view, bytes and detach key together before charging.
    pub fn bound_mirror(
        &mut self,
        id: BufferId,
        shared: bool,
        len: usize,
    ) -> Result<BoundMirror<'_>, Fault<H::Error>> {
        Self::lend_mirror(
            self.slots.write()?,
            self.bank,
            self.count,
            id,
            MirrorRequest::view(shared, len),
            || Ok(()),
        )
    }

    /// Latch each stop before borrowing another host view.
    pub fn extension_mirror(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        request: MirrorRequest,
    ) -> Result<BoundMirror<'_>, Fault<H::Error>> {
        Self::lend_mirror(
            self.slots.write_funded(host, budget)?,
            self.bank,
            self.count,
            id,
            request,
            || budget.check(host),
        )
    }

    fn lend_mirror(
        slots: &mut [BufferSlot<H::BufferBytes>],
        bank: Option<Bank>,
        count: usize,
        id: BufferId,
        request: MirrorRequest,
        poll: impl FnMut() -> Result<(), Fault<H::Error>>,
    ) -> Result<BoundMirror<'_>, Fault<H::Error>> {
        let (owner, identity) = Self::mirror_identity(slots, bank, count, id)?;
        match slots
            .get_mut(owner.slot(count)?)
            .ok_or(Fault::Capacity)?
            .edit(owner, bank)?
        {
            Slot::Local(entry) => {
                let len = entry.shape.byte_length();
                let host_only = entry.shape.is_protected() && entry.memory.is_none();
                let matches = match request {
                    MirrorRequest::Private(expected) => expected == len,
                    MirrorRequest::Reauthorize => host_only,
                    MirrorRequest::Shared(_) => false,
                };
                if !matches {
                    return Err(Fault::InvalidState);
                }
                let shape = entry.shape.protected().map_err(|_| Fault::InvalidState)?;
                let mirror = entry.data.mirror_checked(len, Fault::Capacity, poll)?;
                Ok(climb_buffer_bytes::private_mirror(
                    identity,
                    host_only,
                    &mut entry.memory,
                    mirror.stage(Some((&mut entry.shape, shape))),
                ))
            }
            Slot::Fixed(base) => {
                let len = base.length;
                if id != base.last || request != MirrorRequest::Shared(len) {
                    return Err(Fault::InvalidState);
                }
                // Mutable access through any older prefix invalidates this flag.
                Ok(climb_buffer_bytes::shared_mirror(
                    identity,
                    &mut base.memory,
                    base.data
                        .mirror_checked(len, Fault::Capacity, poll)?
                        .stage(None),
                ))
            }
            Slot::Prefix { .. } | Slot::Shared(..) | Slot::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    /// Keep the backing store and its payer borrowed together. Lending the
    /// host storage can signal cancellation before we invalidate the mirror.
    pub fn get_mut<'a>(
        &'a mut self,
        host: &'a H,
        budget: &'a mut Budget,
        id: BufferId,
    ) -> Result<(Buffer, &'a mut [u8]), Fault<H::Error>> {
        self.check_payer(budget)?;
        let (shape, bytes) = self.destination(id)?;
        budget.check(host)?;
        Ok((shape, bytes.into_mut()))
    }

    /// Admit only a local extension argument. Lend the host storage before
    /// checking cancellation, but keep the mirror clean until the write.
    pub fn extension_write<'a>(
        &'a mut self,
        host: &H,
        budget: &'a mut Budget,
        id: BufferId,
    ) -> Result<Option<LocalWrite<'a>>, Fault<H::Error>> {
        self.check_payer(budget)?;
        let shape = self.shape(host, id)?;
        if shape.is_shared() || shape.is_detached() || shape.is_immutable() {
            return Ok(None);
        }
        let (current, bytes) = self.destination(id)?;
        if current != shape {
            return Err(Fault::InvalidState);
        }
        budget.check(host)?;
        Ok(Some(bytes))
    }

    fn destination(&mut self, id: BufferId) -> Result<(Buffer, LocalWrite<'_>), Fault<H::Error>> {
        if matches!(self.slot(id)?, Slot::Fixed(_) | Slot::Prefix { .. }) {
            let shape = self.get(id)?.0;
            let owner = self.owner(id)?;
            let Slot::Fixed(base) = self.slot_mut(owner)? else {
                return Err(Fault::InvalidState);
            };
            let bytes = base
                .data
                .prepare_write(base.length)
                .and_then(|bytes| bytes.narrow(0..shape.byte_length()))
                .map_err(|_| Fault::Capacity)?;
            return Ok((shape, bytes));
        }
        let entry = self.entry_mut(id)?;
        let bytes = entry
            .data
            .prepare_write(entry.shape.byte_length())
            .map_err(|_| Fault::Capacity)?;
        Ok((entry.shape, bytes))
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
        self.check_payer(out.budget())?;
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
            let id = BufferId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
            let row = self.slots.read()?.get(index).ok_or(Fault::Capacity)?;
            let slot = row.read(id, self.bank)?;
            out.check()?;
            if serials {
                out.named_u64("serial", row.serial()?)?;
            }
            if let Slot::Shared(_, grant, _) = slot {
                let key = grant.key();
                let escrow = host.escrow_shared(key).map_err(Fault::Host)?;
                out.check()?;
                let escrow = escrow.ok_or(Fault::Unsupported)?;
                let block = grant.resolve(host.shared_memory(key))?;
                let token = escrow.token_for(block.memory())?;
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
            let bytes = match slot {
                Slot::Fixed(base) => {
                    fixed_shape(base.length)?.write_snapshot(out)?;
                    out.named_u8(
                        "sharing",
                        if base.memory.is_some() {
                            MIRRORED_SHARED
                        } else {
                            FIXED_SHARED
                        },
                    )?;
                    out.named_size("first", base.first)?;
                    if let Some(memory) = base.memory {
                        out.named_size("memory_id", memory.address())?;
                        out.named_flag("dirty", base.data.dirty())?;
                    }
                    base.bytes()?
                }
                Slot::Prefix { owner, shape, .. } => {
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
                        out.named_flag("has_memory", entry.memory.is_some())?;
                        if let Some(memory) = entry.memory {
                            out.named_size("memory_id", memory.address())?;
                            out.named_flag("dirty", entry.data.dirty())?;
                        }
                    }
                    entry.bytes()?
                }
                Slot::Shared(..) | Slot::Escrow(_) => {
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
            input.reprice_store::<PreviousSlot<H::BufferBytes, bool>, BufferSlot<H::BufferBytes>>(
                budget, capacity,
            )?;
        } else if input.legacy_storage() && !input.legacy_gc() {
            input.reprice_store::<PreviousRow<H::BufferBytes>, BufferSlot<H::BufferBytes>>(
                budget, capacity,
            )?;
        } else if input.legacy_storage() {
            input.reprice_store::<PreviousSlot<H::BufferBytes, PreviousMirror>, BufferSlot<H::BufferBytes>>(
                budget, capacity,
            )?;
        } else if input.legacy_gc() {
            input
                .reprice_store::<Option<Slot<H::BufferBytes, usize, Buffer, ()>>, BufferSlot<H::BufferBytes>>(
                    budget, capacity,
                )?;
        } else {
            input.require_store::<BufferSlot<H::BufferBytes>>(budget, capacity)?;
        }
        input.check()?;
        let (mut slots, mut memory) =
            pin!(Metered::reserve(host, budget, capacity, || host.buffer_slots(capacity))).await?;
        Self::initialize_slots(host, &mut memory, &mut slots)?;
        let mut incomplete = 0usize;
        let bank = Bank::issue()?;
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
                if input.legacy_storage() {
                    input.reprice_store::<PreviousShared<'_>, SharedMemory<'_>>(&memory, 1)?;
                    if waiters.is_some() {
                        input.reprice_store::<PreviousQueue<'_>, WaitQueue<'_>>(&memory, 1)?;
                    }
                }
                input.require_memory(&memory, bytes)?;
                memory.grow(host, bytes)?;
                let slot = slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
                slot.vacant()?.install(
                    Slot::Escrow(Escrow {
                        bank,
                        token,
                        shape: SharedExtent {
                            length: shape.byte_length(),
                            maximum: (!shape.is_fixed_length()).then_some(shape.max_byte_length()),
                        },
                        waiters: waiters
                            .map(u32::try_from)
                            .transpose()
                            .map_err(|_| Fault::Overflow)?,
                        id,
                    }),
                    serial,
                );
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
                    let slice = slots.write()?;
                    let Slot::Fixed(base_slot) = slice
                        .get(base)
                        .ok_or(Fault::Capacity)?
                        .read(owner, Some(bank))?
                    else {
                        return Err(SnapshotError::Invalid);
                    };
                    let previous = if base_slot.last == owner {
                        base_slot.first
                    } else {
                        let previous = base_slot.last.slot(index)?;
                        let Slot::Prefix { shape, .. } = slice
                            .get(previous)
                            .ok_or(Fault::Capacity)?
                            .read(base_slot.last, Some(bank))?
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
                    let Slot::Fixed(base_slot) = slice
                        .get_mut(base)
                        .ok_or(Fault::Capacity)?
                        .edit(owner, Some(bank))?
                    else {
                        return Err(Fault::InvalidState.into());
                    };
                    base_slot.last = id;
                    slice
                        .get_mut(index)
                        .ok_or(Fault::Capacity)?
                        .vacant()?
                        .install(
                            Slot::Prefix {
                                id,
                                owner,
                                shape,
                                bank,
                            },
                            serial,
                        );
                    input.end()?;
                    continue;
                }
                _ => return Err(SnapshotRecordError::Flag.into()),
            };
            let bound = if tag == MIRRORED_SHARED {
                if input.legacy_mirrors() {
                    return Err(SnapshotError::Invalid);
                }
                true
            } else {
                // A pre-v32 detach key protects the bytes without granting a memory.
                shape.is_protected()
                    && !input.legacy_mirrors()
                    && (input.requires_mirror_owner() || input.named_flag("has_memory")?)
            };
            let binding = if bound {
                let id = climb_mirror::memory_id(input.named_size("memory_id")?)
                    .ok_or(SnapshotError::Invalid)?;
                Some((id, input.named_flag("dirty")?))
            } else {
                None
            };
            input.require_remaining(
                headers
                    .checked_add(shape.byte_length())
                    .ok_or(Fault::Overflow)?,
            )?;
            input.require_memory(&memory, shape.byte_length())?;
            let mut entry = pin!(Self::allocate(host, &mut memory, bank, id, shape)).await?;
            for byte in entry.bytes_mut()? {
                *byte = input.named_u8("byte")?;
            }
            if let Some((memory, dirty)) = binding {
                entry.memory = Some(memory);
                if !dirty {
                    entry.data.restore_clean();
                }
            }
            input.end()?;
            let slot = slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
            slot.vacant()?.install(
                match first {
                    Some(first) => Slot::Fixed(Fixed {
                        bank,
                        first,
                        length: shape.byte_length(),
                        last: id,
                        data: entry.data,
                        memory: entry.memory,
                    }),
                    None => Slot::Local(entry),
                },
                serial,
            );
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
            bank: Some(bank),
            owner: None,
        })
    }

    /// Only a published or linked store has a heap owner.
    pub fn matches_heap(&self, heap: Option<Identity>) -> bool {
        self.owner == heap && (heap.is_some() || self.count == 0)
    }

    /// Resolve a wait word's shape and external registration requirement
    /// only in the heap paired with this backing store.
    pub fn wait_shape(
        &self,
        host: &H,
        owner: Identity,
        id: BufferId,
    ) -> Result<(Buffer, bool), Fault<H::Error>> {
        if !self.matches_heap(Some(owner)) {
            return Err(Fault::InvalidState);
        }
        self.live_shape(host, id)
    }

    /// Read the shape of a published wrapper only in its paired heap.
    pub fn published_shape(
        &self,
        host: &H,
        owner: Identity,
        id: BufferId,
    ) -> Result<Buffer, Fault<H::Error>> {
        Ok(self.wait_shape(host, owner, id)?.0)
    }

    fn live_shape(&self, host: &H, id: BufferId) -> Result<(Buffer, bool), Fault<H::Error>> {
        match self.slot(id)? {
            Slot::Local(_) | Slot::Fixed(_) | Slot::Prefix { .. } => Ok((self.get(id)?.0, false)),
            Slot::Shared(_, grant, _) => Ok((
                grant.resolve(host.shared_memory(grant.key()))?.shape()?,
                true,
            )),
            Slot::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    /// Bind validated, nonempty restored storage once to its receiving heap.
    pub fn link(&mut self, owner: Identity, count: u32) -> Result<(), Fault<H::Error>> {
        if self.owner.is_some() || count == 0 || usize::try_from(count).ok() != Some(self.count) {
            return Err(Fault::InvalidState);
        }
        self.owner = Some(owner);
        Ok(())
    }

    /// Validate views against the saved length before contacting the host.
    /// An escrowed block cannot back a saved local wait registration.
    pub fn snapshot_shape(&self, id: BufferId) -> Result<(Buffer, bool), Fault<H::Error>> {
        match self.slot(id)? {
            Slot::Escrow(record) => Ok((record.shape.buffer()?, true)),
            Slot::Local(_) | Slot::Fixed(_) | Slot::Prefix { .. } => Ok((self.get(id)?.0, false)),
            Slot::Shared(..) => Err(Fault::InvalidState),
        }
    }

    /// Finalize a staged restore only after validating all records, live
    /// charges and EOF. Only return the table after all grants succeed.
    /// A later refusal must not leave earlier grants usable. The caller
    /// still discards the rest of the staged instance on failure.
    /// When the validated heap contains children, supply the receiving host's
    /// permission selector so withdrawal stops the next shared request.
    pub fn authorize_shared(
        mut self,
        restored: &mut CompletedRestore<'_, H>,
        child_grant: Option<fn(&H) -> bool>,
    ) -> Result<Self, Fault<H::Error>> {
        let (host, budget) = restored.receiver();
        self.check_payer(budget)?;
        // Storage selection and each shared callback can withdraw
        // restore permission. The next callback could hide that change.
        let check = |restored: &mut CompletedRestore<'_, H>| match child_grant {
            Some(granted) => restored
                .check_grant(Capability::SecondaryRealms, granted)
                .map_err(Fault::widen),
            None => restored.check(),
        };
        for index in 0..self.count {
            restored.check()?;
            let id = BufferId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
            let slot = self.slot_mut(id)?;
            if let Slot::Escrow(record) = slot {
                check(restored)?;
                let shape = record.shape.buffer()?;
                let key = host.authorize_shared(record.token).map_err(Fault::Host)?;
                check(restored)?;
                let key = key.ok_or(Fault::MissingCapability(Capability::SharedMemory))?;
                let memory = host.shared_memory(key);
                check(restored)?;
                let memory = memory.ok_or(Fault::MissingCapability(Capability::SharedMemory))?;
                let escrow = host.escrow_shared(key).map_err(Fault::Host)?;
                check(restored)?;
                let escrow = escrow.ok_or(Fault::MissingCapability(Capability::SharedMemory))?;
                if escrow.token_for(memory)? != record.token {
                    return Err(Fault::MissingCapability(Capability::SharedMemory));
                }
                if memory.waiter_capacity()
                    != record
                        .waiters
                        .map(usize::try_from)
                        .transpose()
                        .map_err(|_| Fault::Overflow)?
                {
                    return Err(Fault::SharedBinding(BindingError::Incompatible));
                }
                let (grant, _) = Grant::bind(key, memory, shape).map_err(|e| match e.reason() {
                    Ok(reason) => Fault::SharedBinding(reason),
                    Err(fault) => fault,
                })?;
                grant.resolve(host.shared_memory(key))?;
                check(restored)?;
                *slot = Slot::Shared(id, grant, record.bank);
            }
        }
        check(restored)?;
        Ok(self)
    }

    fn shared<'h, E>(&self, host: &'h H, id: BufferId) -> Result<Option<Block<'h>>, Fault<E>> {
        match self.slot(id)? {
            Slot::Local(_) | Slot::Fixed(_) | Slot::Prefix { .. } => Ok(None),
            Slot::Shared(_, grant, _) => Ok(Some(grant.resolve(host.shared_memory(grant.key()))?)),
            Slot::Escrow(_) => Err(Fault::InvalidState),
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
        slot.read(id, self.bank)
    }

    fn slot_mut<E>(&mut self, id: BufferId) -> Result<&mut Slot<H::BufferBytes>, Fault<E>> {
        let index = id.slot(self.count)?;
        let slot = self.slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
        slot.edit(id, self.bank)
    }

    /// No mutable access to a published immutable block. Fresh buffers
    /// and snapshot data are initialized in isolation before publication.
    fn entry_mut(&mut self, id: BufferId) -> Result<&mut Entry<H::BufferBytes>, Fault<H::Error>> {
        let entry = match self.slot_mut(id)? {
            Slot::Local(entry) => entry,
            Slot::Shared(..) | Slot::Fixed(_) | Slot::Prefix { .. } => {
                return Err(Fault::Unsupported);
            }
            Slot::Escrow(_) => return Err(Fault::InvalidState),
        };
        if entry.shape.is_immutable() {
            return Err(Fault::InvalidState);
        }
        Ok(entry)
    }

    fn initialize_slots(
        host: &H,
        budget: &mut Budget,
        slots: &mut Metered<H::BufferSlots>,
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
        bank: Bank,
        id: BufferId,
        shape: Buffer,
    ) -> Result<Entry<H::BufferBytes>, Fault<H::Error>> {
        let length = shape.byte_length();
        let data = if length == 0 {
            None
        } else {
            Some(pin!(memory.extend_storage(host, length, || host.buffer_bytes(length))).await?)
        };
        Ok(Entry {
            bank,
            shape,
            data: Bytes::new(id, data),
            memory: None,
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
    /// Snapshot identities are untrusted until checked against the restored store.
    pub fn read_snapshot<H, R>(
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input.named_u32("array_buffer_id").map(Self)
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

/// A validated transfer ties the destination shape to one source store.
#[must_use]
pub struct TransferPlan<'a, H: BufferHost> {
    buffers: &'a mut Buffers<H>,
    host: &'a H,
    source: BufferId,
    shape: Buffer,
}

impl<'a, H: BufferHost> TransferPlan<'a, H> {
    pub const fn shape(&self) -> Buffer {
        self.shape
    }

    pub async fn prepare(
        self,
        budget: &'a mut Budget,
    ) -> Result<Publication<'a, H>, Fault<H::Error>> {
        let prepared = pin!(self.buffers.prepare(self.host, budget, self.shape)).await?;
        Ok(Publication {
            prepared,
            source: Some(self.source),
        })
    }
}

#[derive(Debug)]
pub enum TransferError<E> {
    Fault(Fault<E>),
    Shape(jillclimb_typed_array::Error),
}

/// Only a fresh allocation can be initialized by the caller.
#[must_use]
pub struct Prepared<'a, H: BufferHost> {
    buffers: &'a mut Buffers<H>,
    host: &'a H,
    entry: Entry<H::BufferBytes>,
    growth: Option<Metered<H::BufferSlots>>,
    memory: Reservation<'a>,
}

impl<'a, H: BufferHost> Prepared<'a, H> {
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
        self.ready().commit()
    }

    pub const fn ready(self) -> Publication<'a, H> {
        Publication {
            prepared: self,
            source: None,
        }
    }

    fn publish(
        mut self,
        detach: Option<BufferId>,
        owner: Option<Identity>,
    ) -> Result<Published<H>, Fault<H::Error>> {
        let id = self.entry.data.owner();
        let count = self.buffers.count.checked_add(1).ok_or(Fault::Overflow)?;
        let serial = self.buffers.issued;
        let issued = serial.checked_add(1).ok_or(Fault::Overflow)?;
        let bank = self.entry.bank;

        let old = self.buffers.slots.write()?;
        let (slots, source) = if let Some(mut replacement) = self.growth {
            let next = replacement
                .write()?
                .get_mut(..count)
                .ok_or(Fault::Capacity)?;
            let source = Relocation::new(old, next).install(
                self.host,
                &mut self.memory,
                self.entry,
                detach,
                serial,
            )?;
            let slots = core::mem::replace(&mut self.buffers.slots, replacement);
            (Some(slots), source)
        } else {
            let next = old.get_mut(..count).ok_or(Fault::Capacity)?;
            (
                None,
                self.entry
                    .install(self.host, &mut self.memory, next, detach, 0, serial)?,
            )
        };
        self.buffers.owner = owner;
        self.buffers.count = count;
        self.buffers.issued = issued;
        self.buffers.bank = Some(bank);
        self.memory.keep();
        Ok(Published {
            id,
            _slots: slots,
            _source: source,
        })
    }
}

/// Hold both admitted views until installation commits. If a host poll
/// unwinds, dropping the replacement must not destroy published buffers.
struct Relocation<'a, B> {
    old: &'a mut [BufferSlot<B>],
    next: &'a mut [BufferSlot<B>],
    moved: usize,
}

impl<'a, B: AsRef<[u8]> + AsMut<[u8]>> Relocation<'a, B> {
    const fn new(old: &'a mut [BufferSlot<B>], next: &'a mut [BufferSlot<B>]) -> Self {
        Self {
            old,
            next,
            moved: 0,
        }
    }

    fn install<E>(
        mut self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        entry: Entry<B>,
        detach: Option<BufferId>,
        serial: u64,
    ) -> Result<Option<Bytes<B, BufferId>>, Fault<E>> {
        for (before, after) in self.old.iter_mut().zip(self.next.iter_mut()) {
            budget.poll(signal).map_err(Stop::fault)?;
            let id = BufferId(u32::try_from(self.moved).map_err(|_| Fault::Overflow)?);
            before.read(id, Some(entry.bank))?;
            after.vacant()?;
            self.moved = self.moved.checked_add(1).ok_or(Fault::Overflow)?;
            swap(before, after);
        }
        let source = entry.install(
            signal,
            budget,
            self.next,
            detach,
            size_of_val(self.old),
            serial,
        )?;
        self.moved = 0;
        Ok(source)
    }
}

impl<B> Drop for Relocation<'_, B> {
    fn drop(&mut self) {
        for (before, after) in self
            .old
            .iter_mut()
            .zip(self.next.iter_mut())
            .take(self.moved)
        {
            swap(before, after);
        }
    }
}

/// Keep retiring host allocations alive until the heap commits its wrapper.
#[must_use]
struct Published<H: BufferHost> {
    id: BufferId,
    _slots: Option<Metered<H::BufferSlots>>,
    _source: Option<Bytes<H::BufferBytes, BufferId>>,
}

/// A buffer whose identity cannot escape before publication. A transfer
/// always copies and detaches the same source, even for a zero-length result.
#[must_use]
pub struct Publication<'a, H: BufferHost> {
    prepared: Prepared<'a, H>,
    source: Option<BufferId>,
}

impl<'a, H: BufferHost> Publication<'a, H> {
    /// Resolve the store before reserving any space for its new wrapper.
    /// The borrow retains the checked store until publication finishes.
    pub fn for_heap(self, owner: Identity) -> Result<HeapPublication<'a, H>, Fault<H::Error>> {
        let previous = self.prepared.buffers.owner;
        if previous != Some(owner) && (previous.is_some() || self.prepared.buffers.count != 0) {
            return Err(Fault::InvalidState);
        }
        Ok(HeapPublication {
            publication: self,
            owner,
        })
    }

    pub const fn shape(&self) -> Buffer {
        self.prepared.entry.shape
    }

    pub const fn host(&self) -> &'a H {
        self.prepared.host
    }

    pub fn budget(&mut self) -> &mut Budget {
        &mut self.prepared.memory
    }

    pub fn commit(self) -> Result<BufferId, Fault<H::Error>> {
        if self.prepared.buffers.owner.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(self.publish(None)?.id)
    }

    fn publish(self, owner: Option<Identity>) -> Result<Published<H>, Fault<H::Error>> {
        let mut prepared = self.prepared;
        if let Some(source) = self.source {
            // Host storage may have lost capacity across allocation.
            let (_, bytes) = prepared.buffers.get(source)?;
            let length = prepared.entry.shape.byte_length();
            prepared
                .memory
                .charge(prepared.host, Resource::Fuel, length)?;
            prepared
                .entry
                .copy_from(prepared.host, &mut prepared.memory, bytes)
                .map_err(Fault::widen)?;
        }
        prepared.publish(self.source, owner)
    }
}

/// A single publication into its issuing heap. No mutable publication
/// reference can replace the checked store before commit.
#[must_use]
pub struct HeapPublication<'a, H: BufferHost> {
    publication: Publication<'a, H>,
    owner: Identity,
}

impl<'a, H: BufferHost> HeapPublication<'a, H> {
    pub const fn first(&self) -> bool {
        self.publication.prepared.buffers.owner.is_none()
    }

    pub const fn host(&self) -> &'a H {
        self.publication.host()
    }

    pub fn budget(&mut self) -> &mut Budget {
        self.publication.budget()
    }

    pub const fn shape(&self) -> Buffer {
        self.publication.shape()
    }

    /// Install the paired heap wrapper before retiring any displaced storage.
    pub fn commit(self, install: impl FnOnce(BufferId)) -> Result<(), Fault<H::Error>> {
        let published = self.publication.publish(Some(self.owner))?;
        install(published.id);
        drop(published);
        Ok(())
    }
}

/// Initialize host storage using `Default`. Slots cannot be cloned.
pub struct BufferSlot<B>(Option<Occupied<B>>);

struct Occupied<B> {
    slot: Slot<B>,
    serial: u64,
}

// Birth serials and dense indices are both local to the issuing table.
// Restore assigns new provenance. It must survive growth and compaction.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Bank(NonZeroUsize);

impl Bank {
    fn issue<E>() -> Result<Self, Fault<E>> {
        use core::sync::atomic::Ordering::Relaxed;
        static NEXT: AtomicUsize = AtomicUsize::new(usize::MAX);
        NEXT.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1))
            .ok()
            .and_then(NonZeroUsize::new)
            .map(Self)
            .ok_or(Fault::Overflow)
    }
}

#[expect(
    dead_code,
    reason = "v36 collected realms paid for both the old slot and its serial"
)]
struct PreviousRow<B>(PreviousSlot<B, PreviousMirror>, u64);

impl<B> BufferSlot<B> {
    fn serial<E>(&self) -> Result<u64, Fault<E>> {
        Ok(self.0.as_ref().ok_or(Fault::InvalidState)?.serial)
    }

    fn mirror_id<E>(&self, view: &Self) -> Result<MirrorId, Fault<E>> {
        let owner = u32::try_from(self.serial()?).map_err(|_| Fault::Overflow)?;
        let view = u32::try_from(view.serial()?).map_err(|_| Fault::Overflow)?;
        MirrorId::new(owner, view).ok_or(Fault::InvalidState)
    }

    // A host can reorder records without changing the address or extent
    // of either view. Admit the record on the actual slice being used.
    fn read<E>(&self, id: BufferId, bank: Option<Bank>) -> Result<&Slot<B>, Fault<E>> {
        match &self.0 {
            Some(row) if Some(row.slot.bank()) == bank && row.slot.id() == id => Ok(&row.slot),
            _ => Err(Fault::InvalidState),
        }
    }

    fn edit<E>(&mut self, id: BufferId, bank: Option<Bank>) -> Result<&mut Slot<B>, Fault<E>> {
        match &mut self.0 {
            Some(row) if Some(row.slot.bank()) == bank && row.slot.id() == id => Ok(&mut row.slot),
            _ => Err(Fault::InvalidState),
        }
    }

    const fn vacant<E>(&mut self) -> Result<Vacant<'_, B>, Fault<E>> {
        if self.0.is_some() {
            return Err(Fault::InvalidState);
        }
        Ok(Vacant { slot: self })
    }
}

struct Vacant<'a, B> {
    slot: &'a mut BufferSlot<B>,
}

impl<B> Vacant<'_, B> {
    fn install(self, slot: Slot<B>, serial: u64) {
        self.slot.0 = Some(Occupied { slot, serial });
    }
}

impl<B> Default for BufferSlot<B> {
    fn default() -> Self {
        Self(None)
    }
}

// Through v34 a reservation counted even vacant slots. Express the old
// layout in terms of the host's byte handle; its size is not fixed by the VM.
#[expect(dead_code, reason = "only used to reprice saved reservations")]
enum PreviousSlot<B, M> {
    Vacant,
    Local(PreviousEntry<B, M>),
    Fixed(PreviousFixed<B, M>),
    Prefix { owner: BufferId, shape: Buffer },
    Shared { key: SharedId, identity: usize },
    Escrow(PreviousEscrow),
}

#[expect(dead_code, reason = "only used to reprice saved reservations")]
struct PreviousEntry<B, M> {
    mirror: M,
    shape: Buffer,
    data: Option<B>,
}

#[expect(dead_code, reason = "only used to reprice saved reservations")]
struct PreviousFixed<B, M> {
    mirror: M,
    first: usize,
    length: usize,
    last: BufferId,
    data: Option<B>,
}

#[expect(dead_code, reason = "only used to reprice saved reservations")]
struct PreviousEscrow {
    token: SharedToken,
    shape: Buffer,
    waiters: Option<usize>,
}

// Each imported block paid for its own header and, when present, a queue
// header. The word and waiter arrays keep the same representation.
#[expect(dead_code, reason = "only used to reprice saved reservations")]
struct PreviousShared<'a> {
    initial: Buffer,
    length: AtomicUsize,
    words: &'a [AtomicU64],
    waiters: Option<WaitBlock<'a>>,
}

#[expect(dead_code, reason = "only used to reprice saved reservations")]
struct PreviousQueue<'a> {
    slots: &'a [WaitSlot],
    locked: AtomicBool,
    agents: AtomicU64,
    blocks: AtomicU64,
    batches: AtomicU64,
}

#[expect(dead_code, reason = "saved in buffer tables from v32 through v34")]
enum PreviousMirror {
    Unbound,
    Protected,
    Clean(usize),
    Dirty(usize),
}

// Restore substitutes an uncompressed address, a complete buffer shape
// and no store stamp solely to price the previously owned row layout.
enum Slot<B, M = MemoryId, S = SharedExtent, K = Bank> {
    Local(Entry<B, M, K>),
    Fixed(Fixed<B, M, K>),
    Prefix {
        bank: K,
        id: BufferId,
        owner: BufferId,
        shape: Buffer,
    },
    Shared(BufferId, Grant, K),
    Escrow(Escrow<S, K>),
}

impl<B> Slot<B> {
    const fn bank(&self) -> Bank {
        match self {
            Self::Local(entry) => entry.bank,
            Self::Fixed(base) => base.bank,
            Self::Prefix { bank, .. } | Self::Shared(_, _, bank) => *bank,
            Self::Escrow(record) => record.bank,
        }
    }

    fn visit(&mut self, gc: &mut Gc<'_>) -> GcResult {
        match self {
            Self::Fixed(base) => base.last.gc(gc),
            Self::Prefix { owner, .. } => owner.gc(gc),
            Self::Local(_) | Self::Shared(..) => Ok(()),
            Self::Escrow(_) => Err(Fault::InvalidState),
        }
    }

    // The local index moves with the wrapper. Its birth serial, bytes and
    // acknowledged native writes survive the move.
    fn relocate(&mut self, next: BufferId) -> GcResult {
        let data = match self {
            Self::Local(entry) => &mut entry.data,
            Self::Fixed(base) => &mut base.data,
            Self::Shared(id, ..) | Self::Prefix { id, .. } => {
                *id = next;
                return Ok(());
            }
            Self::Escrow(_) => return Err(Fault::InvalidState),
        };
        let clean = !data.dirty();
        *data = data.take(next);
        if clean {
            data.restore_clean();
        }
        Ok(())
    }

    const fn id(&self) -> BufferId {
        match self {
            Self::Local(entry) => entry.data.owner(),
            Self::Fixed(base) => base.data.owner(),
            Self::Prefix { id, .. } | Self::Shared(id, ..) => *id,
            Self::Escrow(record) => record.id,
        }
    }
}

/// Extending a mirrored shared prefix requires its native owner.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SharedPrefix<T> {
    Local(T),
    Mirror(T, MemoryId),
}

/// A staged buffer shape, detach key and dirty flag travel with the bytes.
pub type BoundMirror<'a, P = ()> = climb_buffer_bytes::BoundMirror<'a, Buffer, P>;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum MirrorRequest {
    Private(usize),
    Shared(usize),
    /// Check the full length from the existing protected service row.
    Reauthorize,
}

impl MirrorRequest {
    pub const fn view(shared: bool, len: usize) -> Self {
        if shared {
            Self::Shared(len)
        } else {
            Self::Private(len)
        }
    }
}

struct Fixed<B, M = MemoryId, K = Bank> {
    bank: K,
    first: usize,
    length: usize,
    last: BufferId,
    data: Bytes<B, BufferId>,
    memory: Option<M>,
}

impl<B: AsRef<[u8]>> Fixed<B> {
    fn bytes<E>(&self) -> Result<&[u8], Fault<E>> {
        self.data.read(self.length).map_err(|_| Fault::Capacity)
    }

    fn view<E>(&self, shape: Buffer) -> Result<(Buffer, &[u8]), Fault<E>> {
        let bytes = self
            .bytes()?
            .get(..shape.byte_length())
            .ok_or(Fault::Capacity)?;
        Ok((shape, bytes))
    }
}

struct SharedExtent {
    length: usize,
    maximum: Option<usize>,
}

impl SharedExtent {
    fn buffer<E>(&self) -> Result<Buffer, Fault<E>> {
        Buffer::shared(self.length, self.maximum).map_err(|_| Fault::InvalidState)
    }
}

struct Escrow<S = SharedExtent, K = Bank> {
    bank: K,
    token: SharedToken,
    shape: S,
    waiters: Option<u32>,
    id: BufferId,
}

/// A retained snapshot token and the block its registry entry names.
/// Only the token travels in the snapshot. Both blocks are borrowed during
/// comparison, so their addresses cannot move or be recycled.
pub struct SharedEscrow<'a> {
    memory: &'a SharedMemory<'a>,
    token: SharedToken,
}

impl<'a> SharedEscrow<'a> {
    pub const fn new(memory: &'a SharedMemory<'a>, token: SharedToken) -> Self {
        Self { memory, token }
    }

    fn token_for<E>(self, memory: &SharedMemory<'_>) -> Result<SharedToken, Fault<E>> {
        if !core::ptr::eq(self.memory, memory) {
            return Err(Fault::MissingCapability(Capability::SharedMemory));
        }
        Ok(self.token)
    }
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

struct Entry<B, M = MemoryId, K = Bank> {
    bank: K,
    shape: Buffer,
    data: Bytes<B, BufferId>,
    memory: Option<M>,
}

impl<B: AsRef<[u8]> + AsMut<[u8]>> Entry<B> {
    fn bytes<E>(&self) -> Result<&[u8], Fault<E>> {
        self.data
            .read(self.shape.byte_length())
            .map_err(|_| Fault::Capacity)
    }

    fn bytes_mut<E>(&mut self) -> Result<&mut [u8], Fault<E>> {
        self.data
            .write(self.shape.byte_length())
            .map_err(|_| Fault::Capacity)
    }

    fn copy_from(
        &mut self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        source: &[u8],
    ) -> Result<(), Fault<Infallible>> {
        copy_and_zero(signal, budget, source, self.bytes_mut()?).map_err(Stop::fault)
    }

    // Consume the reservation before running any destructor owned by the
    // host. Unwinding then leaves exactly the published bytes funded.
    fn replace<E>(
        &mut self,
        signal: &impl Cancellation,
        mut memory: Reservation<'_>,
        original: Buffer,
        next: Self,
    ) -> Result<(), Fault<E>> {
        memory.poll(signal).map_err(Stop::fault)?;
        if self.shape != original || self.data.owner() != next.data.owner() {
            return Err(Fault::InvalidState);
        }
        memory.replace_storage(self, next, original.byte_length())
    }

    fn install<E>(
        self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        slots: &mut [BufferSlot<B>],
        detach: Option<BufferId>,
        old_table_bytes: usize,
        serial: u64,
    ) -> Result<Option<Bytes<B, BufferId>>, Fault<E>> {
        // Staging the wrapper or relocating slots can change the host's
        // byte view. Admit it before refunding storage or detaching a source.
        let bytes = self.bytes();
        budget.poll(signal).map_err(Stop::fault)?;
        bytes?;
        let (vacant, previous) = slots.split_last_mut().ok_or(Fault::Capacity)?;
        let vacant = vacant.vacant()?;
        let source = if let Some(id) = detach {
            let index = id.slot(previous.len())?;
            let Slot::Local(old) = previous
                .get_mut(index)
                .ok_or(Fault::Capacity)?
                .edit(id, Some(self.bank))?
            else {
                return Err(Fault::InvalidState);
            };
            Some(old.detach(signal, budget, Detach::Ordinary(old_table_bytes))?)
        } else {
            budget.release(live::MemoryBytes, old_table_bytes)?;
            None
        };
        vacant.install(Slot::Local(self), serial);
        Ok(source)
    }

    fn detach<E>(
        &mut self,
        signal: &impl Cancellation,
        budget: &mut Budget,
        mode: Detach,
    ) -> Result<Bytes<B, BufferId>, Fault<E>> {
        // Acquiring the writable slot can cancel the task. Retain that borrow
        // through the last poll and the release of the original allocation.
        budget.poll(signal).map_err(Stop::fault)?;
        let (detached, old_table_bytes) = match mode {
            Detach::Ordinary(bytes) => (self.shape.detached(), bytes),
            Detach::Mirror => (self.shape.detached_mirror(), 0),
        };
        let detached = detached.map_err(|_| Fault::InvalidState)?;
        let bytes = old_table_bytes
            .checked_add(self.shape.byte_length())
            .ok_or(Fault::Overflow)?;
        budget.release(live::MemoryBytes, bytes)?;
        self.shape = detached;
        self.memory = None;
        let empty = Bytes::new(self.data.owner(), None);
        Ok(core::mem::replace(&mut self.data, empty))
    }
}

/// Keep the checked slot borrowed through the service's final cancellation
/// poll. Abandoning this loan leaves the local allocation and charge intact.
#[must_use]
pub struct BoundRetirement<'a, H: BufferHost> {
    entry: &'a mut Entry<H::BufferBytes>,
    host: &'a H,
    payer: Account,
}

impl<H: BufferHost> BoundRetirement<'_, H> {
    pub fn commit(self, budget: &mut Budget) -> Result<(), Fault<H::Error>> {
        budget.check(self.host)?;
        self.payer.check(budget)?;
        self.entry
            .detach(self.host, budget, Detach::Mirror)
            .map(drop)
    }
}

#[derive(Clone, Copy)]
enum Detach {
    Ordinary(usize),
    Mirror,
}

/// A single synchronous write to a freshly resolved element.
pub enum AtomicDestination<'a> {
    Local(LocalWrite<'a>),
    Shared(Lane<'a>),
}

/// An external grant without a queue cannot use realm-local waiters.
pub enum WaitService<'a> {
    Isolated,
    Disabled,
    Shared(&'a WaitQueue<'a>),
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
