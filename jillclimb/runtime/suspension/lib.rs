//! Realm-local frames parked across generator yields or asynchronous jobs.
#![no_std]

use core::future::Future;
use core::mem;
use core::pin::pin;

use jillclimb_frames::{FrameHost, Stack};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Fault, Host, Resource};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, Value};

/// Both views must expose the same stable, exclusively owned slots.
pub trait SuspensionHost<C>: FrameHost<C>
where
    C: Copy,
{
    type Suspensions: AsRef<[Slot<C, Self::Registers>]> + AsMut<[Slot<C, Self::Registers>]> + Send;

    fn suspensions(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::Suspensions, Self::Error>> + Send;
}

/// Verify one parked cursor before reserving its register window.
/// The returned future may borrow the live decoder and spend its budget.
pub trait ContextReader<H, C>: Sync
where
    H: SuspensionHost<C>,
    C: Copy,
{
    fn context<R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
        registers: usize,
    ) -> impl Future<Output = Result<C, SnapshotError<H::Error, R::Error>>> + Send
    where
        R: Reader;
}

/// Each live frame belongs to exactly one object. Moving an entry in this
/// table never changes its guest identity.
pub struct Suspensions<H, C>
where
    H: SuspensionHost<C>,
    C: Copy,
{
    slots: Storage<H::Suspensions>,
    len: usize,
}

impl<H, C> Suspensions<H, C>
where
    H: SuspensionHost<C>,
    C: Copy,
{
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            len: 0,
        }
    }

    pub const fn capacity(&self) -> usize {
        self.slots.capacity()
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Check for a snapshot blocker without copying cursors, reading
    /// register windows or charging the guest for the scan.
    pub fn any_context(
        &self,
        host: &H,
        matches: impl Fn(&C) -> bool,
    ) -> Result<bool, Fault<H::Error>> {
        let slots = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        for slot in slots {
            if host.cancelled() {
                return Err(Fault::Cancelled);
            }
            if matches(&slot.0.as_ref().ok_or(Fault::InvalidState)?.context) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Snapshot access in deterministic table order.
    pub fn entry(&self, index: usize) -> Result<Saved<'_, C>, Fault<H::Error>> {
        if index >= self.len {
            return Err(Fault::InvalidState);
        }
        let entry = self
            .slots
            .read()?
            .get(index)
            .ok_or(Fault::Capacity)?
            .0
            .as_ref()
            .ok_or(Fault::InvalidState)?;
        let values = entry.values.as_ref();
        if values.len() != entry.total {
            return Err(Fault::Capacity);
        }
        let (arguments, registers) = values
            .split_at_checked(entry.arguments)
            .ok_or(Fault::InvalidState)?;
        Ok(Saved {
            owner: entry.owner,
            context: entry.context,
            arguments,
            registers,
        })
    }

    /// The caller validates the code location, owner, lexical environment and
    /// all guest references before supplying this image from a snapshot.
    pub async fn restore(
        &mut self,
        host: &H,
        budget: &mut Budget,
        saved: Saved<'_, C>,
    ) -> Result<(), Fault<H::Error>> {
        let mut frame = budget.reserve(host, Resource::Frames, 1)?;
        pin!(self.insert(host, &mut frame, saved, TransferWork::Restore)).await?;
        frame.keep();
        budget.check(host)
    }

    /// Move the active frame into this table, preserving its live charge.
    pub async fn suspend(
        &mut self,
        host: &H,
        stack: &mut Stack<'_, H, C>,
        owner: ObjectId,
    ) -> Result<C, Fault<H::Error>> {
        let context = pin!(stack.park(async |budget, context, arguments, registers| {
            let image = Saved {
                owner,
                context,
                arguments,
                registers,
            };
            pin!(self.insert(host, budget, image, TransferWork::Guest)).await
        }))
        .await?;
        // Retiring host storage can cancel after a move has committed.
        // Finish transferring the charge before reporting terminal failure.
        stack.budget().check(host)?;
        Ok(context)
    }

    /// Move the charge into a stack window. A refused or dropped reservation
    /// preserves the parked frame. Cancellation during retirement is terminal
    /// and the new window owns the transferred charge until stack cleanup.
    pub async fn resume(
        &mut self,
        host: &H,
        stack: &mut Stack<'_, H, C>,
        owner: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        let index = self
            .find(host, stack.budget(), owner, TransferWork::Guest)?
            .ok_or(Fault::InvalidState)?;
        let saved = self.entry(index)?;
        if saved.owner != owner {
            return Err(Fault::InvalidState);
        }
        let context = saved.context;
        let arguments = saved.arguments.len();
        let registers = saved.registers.len();
        pin!(stack.resume(
            host,
            context,
            arguments,
            registers,
            |budget, values, refund| {
                self.remove(host, budget, owner, index, Some((values, refund)))
            }
        ))
        .await?;
        stack.budget().check(host)
    }

    /// An abrupt completion of a not-yet-started generator skips its body.
    pub fn discard(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        let index = self
            .find(host, budget, owner, TransferWork::Guest)?
            .ok_or(Fault::InvalidState)?;
        self.remove(host, budget, owner, index, None)?;
        budget.release(Resource::Frames, 1)?;
        budget.check(host)
    }

    fn find(
        &self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        work: TransferWork,
    ) -> Result<Option<usize>, Fault<H::Error>> {
        budget.check(host)?;
        self.lookup(owner, || work.charge(host, budget, 1))
    }

    fn lookup<E>(
        &self,
        owner: ObjectId,
        mut charge: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<usize>, E>
    where
        E: From<Fault<H::Error>>,
    {
        let slots = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        for (index, slot) in slots.iter().enumerate() {
            charge()?;
            if slot.0.as_ref().ok_or(Fault::InvalidState)?.owner == owner {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    async fn insert(
        &mut self,
        host: &H,
        budget: &mut Budget,
        saved: Saved<'_, C>,
        work: TransferWork,
    ) -> Result<(), Fault<H::Error>> {
        if self.find(host, budget, saved.owner, work)?.is_some() {
            return Err(Fault::InvalidState);
        }
        let len = self.len.checked_add(1).ok_or(Fault::Overflow)?;
        let arguments = saved.arguments.len();
        let total = arguments
            .checked_add(saved.registers.len())
            .ok_or(Fault::Overflow)?;
        work.charge(host, budget, total)?;
        let (mut values, mut memory) =
            pin!(budget.storage(host, total, || host.registers(total))).await?;
        let target = values.as_mut();
        if target.len() != total {
            return Err(Fault::Capacity);
        }
        for (dst, src) in target
            .iter_mut()
            .zip(saved.arguments.iter().chain(saved.registers))
        {
            memory.check(host)?;
            *dst = *src;
        }
        let entry = Entry {
            owner: saved.owner,
            context: saved.context,
            arguments,
            total,
            values,
        };
        if len <= self.capacity() {
            let slots = self.slots.write()?;
            let slot = slots.get_mut(self.len).ok_or(Fault::Capacity)?;
            work.charge(host, &mut memory, 1)?;
            slot.0 = Some(entry);
        } else {
            let capacity =
                memory.growth::<Slot<C, H::Registers>, _>(self.capacity(), len, usize::MAX)?;
            work.charge(host, &mut memory, capacity)?;
            let slots =
                pin!(memory.extend_storage(host, capacity, || host.suspensions(capacity))).await?;
            let mut slots = Storage::accepted(slots, capacity);
            let buffer = slots.write()?;
            for slot in &mut *buffer {
                memory.check(host)?;
                slot.0 = None;
            }
            let (prefix, tail) = buffer
                .split_at_mut_checked(self.len)
                .ok_or(Fault::Capacity)?;
            let last = tail.first_mut().ok_or(Fault::Capacity)?;
            self.transfer(host, &mut memory, work, prefix)?;
            last.0 = Some(entry);
            self.slots = slots;
        }
        self.len = len;
        memory.keep();
        Ok(())
    }

    /// Move existing owners only after validating the new tail. Publication
    /// of the replacement table must be infallible after this returns.
    fn transfer(
        &mut self,
        host: &H,
        budget: &mut Budget,
        work: TransferWork,
        prefix: &mut [Slot<C, H::Registers>],
    ) -> Result<(), Fault<H::Error>> {
        if self.capacity() == 0 {
            return budget.check(host);
        }
        let source = self.slots.write()?;
        if source.len() != prefix.len() {
            return Err(Fault::Capacity);
        }
        work.charge(host, budget, source.len())?;
        // Lengths have been checked. Reverse the entire move if
        // cancellation arrives before publication.
        source.swap_with_slice(prefix);
        if let Err(error) = budget
            .check(host)
            .and_then(|()| budget.release(Resource::MemoryBytes, size_of_val(source)))
        {
            source.swap_with_slice(prefix);
            return Err(error);
        }
        Ok(())
    }

    fn remove(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        index: usize,
        target: Option<(&mut [Value], usize)>,
    ) -> Result<(), Fault<H::Error>> {
        let len = self.len.checked_sub(1).ok_or(Fault::InvalidState)?;
        let buffer = self.slots.write()?;
        if index > len {
            return Err(Fault::Capacity);
        }
        let table_bytes = if len == 0 { size_of_val(buffer) } else { 0 };
        let live = buffer.get_mut(..self.len).ok_or(Fault::Capacity)?;
        let (last, prefix) = live.split_last_mut().ok_or(Fault::Capacity)?;
        let moved = if index == len {
            None
        } else {
            Some(prefix.get_mut(index).ok_or(Fault::InvalidState)?)
        };
        let removed = moved.as_deref().unwrap_or(last);
        let entry = removed.0.as_ref().ok_or(Fault::InvalidState)?;
        if entry.owner != owner {
            return Err(Fault::InvalidState);
        }
        let refund = if let Some((output, refund)) = target {
            let source = entry.values.as_ref();
            if source.len() != entry.total || output.len() != entry.total {
                return Err(Fault::Capacity);
            }
            for (dst, src) in output.iter_mut().zip(source) {
                budget.check(host)?;
                *dst = *src;
            }
            refund
        } else {
            0
        };
        let bytes = entry
            .total
            .checked_mul(size_of::<Value>())
            .and_then(|n| n.checked_add(table_bytes))
            .and_then(|n| n.checked_add(refund))
            .ok_or(Fault::Overflow)?;
        budget.check(host)?;
        budget.release(Resource::MemoryBytes, bytes)?;
        if let Some(slot) = moved {
            mem::swap(slot, last)
        }
        last.0 = None;
        if len == 0 {
            self.slots = Storage::empty();
        }
        self.len = len;
        Ok(())
    }
}

impl<H, C> Suspensions<H, C>
where
    H: SuspensionHost<C>,
    C: Copy,
{
    /// Preserve order and retained capacity. The VM supplies the codec for
    /// the guest cursor and checks which activation kinds may be parked.
    pub fn write_snapshot<W>(
        &self,
        out: &mut Encoder<'_, H, W>,
        context: impl Fn(
            &mut Encoder<'_, H, W>,
            &Saved<'_, C>,
        ) -> Result<(), SnapshotError<H::Error, W::Error>>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        W: Writer,
    {
        out.size(self.capacity())?;
        out.size(self.len)?;
        for index in 0..self.len {
            let saved = self.entry(index)?;
            out.u32(saved.owner.index())?;
            out.size(saved.arguments.len())?;
            out.size(saved.registers.len())?;
            context(out, &saved)?;
            for &value in saved.arguments.iter().chain(saved.registers) {
                out.value(value)?;
            }
        }
        Ok(())
    }

    /// A realm can verify each continuation with temporary host storage
    /// before reserving its window. Links to other frames are checked against
    /// the already validated prefix while both reservations are still armed.
    pub async fn read_snapshot<R>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        reader: &impl ContextReader<H, C>,
        validate: impl Fn(
            &mut Decoder<'_, H, R>,
            &Self,
            &Saved<'_, C>,
        ) -> Result<(), SnapshotError<H::Error, R::Error>>
        + Send,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let (capacity, len) = Self::read_layout(budget, input)?;
        if len == 0 {
            return Ok(Self::new());
        }
        let mut frames = budget.reserve(host, Resource::Frames, len)?;
        input.check()?;
        let (slots, mut memory) =
            pin!(frames.storage(host, capacity, || host.suspensions(capacity))).await?;
        let mut slots = Storage::accepted(slots, capacity);
        for slot in slots.write()? {
            memory.check(host)?;
            slot.0 = None;
        }
        let mut staged = Self { slots, len: 0 };
        for index in 0..len {
            let owner = ObjectId::new(input.u32()?);
            if staged.lookup(owner, || input.check())?.is_some() {
                return Err(SnapshotError::Invalid);
            }
            let arguments = input.size()?;
            let registers = input.size()?;
            let context = pin!(reader.context(host, &mut memory, input, owner, registers)).await?;
            let total = arguments
                .checked_add(registers)
                .ok_or(SnapshotError::Invalid)?;
            input.require_remaining(total)?;
            input.require_memory(
                &memory,
                total
                    .checked_mul(size_of::<Value>())
                    .ok_or(SnapshotError::Invalid)?,
            )?;
            let mut values =
                pin!(memory.extend_storage(host, total, || host.registers(total))).await?;
            let target = values.as_mut();
            if target.len() != total {
                return Err(Fault::Capacity.into());
            }
            for value in &mut *target {
                *value = input.value()?;
            }
            let (args, regs) = target
                .split_at_checked(arguments)
                .ok_or(Fault::InvalidState)?;
            validate(
                input,
                &staged,
                &Saved {
                    owner,
                    context,
                    arguments: args,
                    registers: regs,
                },
            )?;
            let table = staged.slots.write()?;
            let slot = table.get_mut(index).ok_or(Fault::Capacity)?;
            memory.check(host)?;
            slot.0 = Some(Entry {
                owner,
                context,
                arguments,
                total,
                values,
            });
            staged.len = index.checked_add(1).ok_or(Fault::Overflow)?;
        }
        memory.check(host)?;
        memory.keep();
        frames.keep();
        Ok(staged)
    }

    /// Check the table dimensions against the checkpoint before reserving frames.
    fn read_layout<R>(
        budget: &Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<(usize, usize), SnapshotError<H::Error, R::Error>>
    where
        R: Reader,
    {
        let capacity = input.size()?;
        let len = input.size()?;
        if capacity < len
            || (len == 0 && capacity != 0)
            || budget.used(Resource::Frames) != 0
            || input.expected(Resource::Frames) != len
        {
            return Err(SnapshotError::Invalid);
        }
        if len != 0 {
            // Each frame needs an owner and two lengths before its cursor and values.
            input.require_remaining(len.checked_mul(20).ok_or(SnapshotError::Invalid)?)?;
            input.require_memory(
                budget,
                capacity
                    .checked_mul(size_of::<Slot<C, H::Registers>>())
                    .ok_or(SnapshotError::Invalid)?,
            )?;
        }
        Ok((capacity, len))
    }
}

impl<H, C> Default for Suspensions<H, C>
where
    H: SuspensionHost<C>,
    C: Copy,
{
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Saved<'a, C> {
    pub owner: ObjectId,
    pub context: C,
    pub arguments: &'a [Value],
    pub registers: &'a [Value],
}

/// Opaque frame storage. The host can allocate empty slots without copying
/// or interpreting any register buffer.
pub struct Slot<C, R>(Option<Entry<C, R>>);

impl<C, R> Default for Slot<C, R> {
    fn default() -> Self {
        Self(None)
    }
}

struct Entry<C, R> {
    owner: ObjectId,
    context: C,
    arguments: usize,
    total: usize,
    values: R,
}

/// Copying a saved frame must preserve the guest's spent fuel.
#[derive(Clone, Copy)]
enum TransferWork {
    Guest,
    Restore,
}

impl TransferWork {
    fn charge<H>(self, host: &H, budget: &mut Budget, units: usize) -> Result<(), Fault<H::Error>>
    where
        H: Host,
    {
        match self {
            Self::Guest => budget.charge(host, Resource::Fuel, units),
            Self::Restore => budget.check(host),
        }
    }
}
