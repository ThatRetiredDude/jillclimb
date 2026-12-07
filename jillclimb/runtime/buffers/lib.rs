//! Realm-local ownership of `ArrayBuffer` storage. Views share a buffer
//! identity and obtain a fresh witness and byte slice for each access.

#![no_std]
#![forbid(unsafe_code)]

use core::mem::{size_of_val, swap};
use core::pin::pin;

use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_typed_array::{Buffer, Transfer};

/// Storage for one agent. Neither service can provide externally shared
/// mutable memory. Slots own independent, stable, initialized byte blocks.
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
}

impl<H: BufferHost> Buffers<H> {
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            count: 0,
        }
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
            memory.charge(host, Resource::Fuel, capacity)?;
            let buffer =
                pin!(memory.extend_storage(host, capacity, || host.buffer_slots(capacity))).await?;
            let mut slots = Storage::accepted(buffer, capacity);
            Self::initialize_slots(host, &mut memory, &mut slots)?;
            Some(slots)
        } else {
            None
        };
        memory.charge(host, Resource::Fuel, shape.byte_length())?;
        let mut entry = pin!(Self::allocate(host, &mut memory, shape)).await?;
        copy_and_zero(host, &mut memory, &[], entry.bytes_mut()?)?;
        Ok(Prepared {
            buffers: self,
            host,
            memory,
            id,
            entry,
            growth,
        })
    }

    /// Apply a checked resize or growth. Failure leaves the original block
    /// visible to every alias. Bytes lost through shrinkage never reappear.
    pub async fn resize(
        &mut self,
        host: &H,
        budget: &mut Budget,
        id: BufferId,
        shape: Buffer,
    ) -> Result<(), Fault<H::Error>> {
        budget.check(host)?;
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
            return Ok(());
        }
        let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
        memory.charge(host, Resource::Fuel, shape.byte_length())?;
        let mut entry = pin!(Self::allocate(host, &mut memory, shape)).await?;
        let old = self.entry_mut(id)?;
        copy_and_zero(host, &mut memory, old.bytes()?, entry.bytes_mut()?)?;
        memory.check(host)?;
        memory.release(Resource::MemoryBytes, original.byte_length())?;
        *old = entry;
        memory.keep();
        Ok(())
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
        let original = self.get(id)?.0;
        if original.is_detached() || original.is_immutable() {
            return Err(Fault::InvalidState);
        }
        budget.charge(host, Resource::Fuel, original.byte_length())?;
        let mut memory = budget.reserve(host, Resource::MemoryBytes, 0)?;
        let mut replacement = pin!(Self::allocate(host, &mut memory, original)).await?;
        let bytes = replacement.bytes_mut()?;
        copy_and_zero(host, &mut memory, self.get(id)?.1, bytes)?;
        let result = write(self, bytes, &mut memory)?;
        let old = self.entry_mut(id)?;
        memory.check(host)?;
        memory.release(Resource::MemoryBytes, original.byte_length())?;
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

    pub fn get(&self, id: BufferId) -> Result<(Buffer, &[u8]), Fault<H::Error>> {
        let index = id.slot(self.count)?;
        let slots = self.slots.read()?;
        let entry = slots
            .get(index)
            .ok_or(Fault::Capacity)?
            .0
            .as_ref()
            .ok_or(Fault::InvalidState)?;
        Ok((entry.shape, entry.bytes()?))
    }

    pub fn get_mut(&mut self, id: BufferId) -> Result<(Buffer, &mut [u8]), Fault<H::Error>> {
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
        out: &mut Encoder<'_, H, W>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        out.size(self.count)?;
        for index in 0..self.count {
            let id = BufferId(u32::try_from(index).map_err(|_| Fault::Overflow)?);
            let (shape, bytes) = self.get(id)?;
            shape.write_snapshot(out)?;
            for &byte in bytes {
                out.u8(byte)?;
            }
        }
        Ok(())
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
        let count = input.size()?;
        let Some(last) = count.checked_sub(1) else {
            return Ok(Self::new());
        };
        if u32::try_from(last).is_err() {
            return Err(SnapshotError::Invalid);
        }
        let mut headers = count
            .checked_mul(Buffer::MIN_SNAPSHOT_BYTES)
            .ok_or(Fault::Overflow)?;
        input.require_remaining(headers)?;
        let capacity = count.checked_next_power_of_two().ok_or(Fault::Overflow)?;
        let bytes = capacity
            .checked_mul(size_of::<BufferSlot<H::BufferBytes>>())
            .ok_or(Fault::Overflow)?;
        input.require_memory(budget, bytes)?;
        input.work(capacity)?;
        let (buffer, mut memory) =
            pin!(budget.storage(host, capacity, || host.buffer_slots(capacity))).await?;
        let mut slots = Storage::accepted(buffer, capacity);
        Self::initialize_slots(host, &mut memory, &mut slots)?;
        for index in 0..count {
            let shape = Buffer::read_snapshot(input)?;
            if !Self::addressable(shape) {
                memory.check(host)?;
                return Err(Fault::Overflow.into());
            }
            headers = headers
                .checked_sub(Buffer::MIN_SNAPSHOT_BYTES)
                .ok_or(Fault::Overflow)?;
            input.require_remaining(
                headers
                    .checked_add(shape.byte_length())
                    .ok_or(Fault::Overflow)?,
            )?;
            input.require_memory(&memory, shape.byte_length())?;
            let mut entry = pin!(Self::allocate(host, &mut memory, shape)).await?;
            for byte in entry.bytes_mut()? {
                *byte = input.u8()?;
            }
            let slot = slots.write()?.get_mut(index).ok_or(Fault::Capacity)?;
            slot.0 = Some(entry);
        }
        memory.check(host)?;
        memory.keep();
        Ok(Self { slots, count })
    }

    /// No mutable access to a published immutable block. Fresh buffers
    /// and snapshot data are initialized in isolation before publication.
    fn entry_mut(&mut self, id: BufferId) -> Result<&mut Entry<H::BufferBytes>, Fault<H::Error>> {
        let index = id.slot(self.count)?;
        let slots = self.slots.write()?;
        let entry = slots
            .get_mut(index)
            .ok_or(Fault::Capacity)?
            .0
            .as_mut()
            .ok_or(Fault::InvalidState)?;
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
        Ok(Entry { shape, data })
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
        copy_and_zero(self.host, &mut self.memory, bytes, self.entry.bytes_mut()?)?;
        self.publish(Some(source))
    }

    fn publish(mut self, detach: Option<BufferId>) -> Result<BufferId, Fault<H::Error>> {
        let count = self.buffers.count.checked_add(1).ok_or(Fault::Overflow)?;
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
                    .install(&mut self.memory, next, detach, size_of_val(old))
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
            self.entry.install(&mut self.memory, next, detach, 0)?;
        }
        self.buffers.count = count;
        self.memory.keep();
        Ok(self.id)
    }
}

/// Initialize host storage using `Default`. Slots cannot be cloned.
pub struct BufferSlot<B>(Option<Entry<B>>);

impl<B> Default for BufferSlot<B> {
    fn default() -> Self {
        Self(None)
    }
}

struct Entry<B> {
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
        Ok(bytes)
    }

    fn install<E>(
        self,
        budget: &mut Budget,
        slots: &mut [BufferSlot<B>],
        detach: Option<BufferId>,
        old_table_bytes: usize,
    ) -> Result<(), Fault<E>> {
        let (vacant, previous) = slots.split_last_mut().ok_or(Fault::Capacity)?;
        if let Some(id) = detach {
            let index = id.slot(previous.len())?;
            let old = previous
                .get_mut(index)
                .ok_or(Fault::Capacity)?
                .0
                .as_mut()
                .ok_or(Fault::InvalidState)?;
            old.detach(budget, old_table_bytes)?;
        } else {
            budget.release(Resource::MemoryBytes, old_table_bytes)?;
        }
        vacant.0 = Some(self);
        Ok(())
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

// Work is charged before allocation. Check cancellation during large copies.
fn copy_and_zero<H>(
    host: &H,
    budget: &mut Budget,
    source: &[u8],
    target: &mut [u8],
) -> Result<(), Fault<H::Error>>
where
    H: Host,
{
    let mut input = source.iter();
    for chunk in target.chunks_mut(1024) {
        budget.check(host)?;
        for byte in chunk {
            *byte = input.next().copied().unwrap_or(0);
        }
    }
    Ok(())
}
