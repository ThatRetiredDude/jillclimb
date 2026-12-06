//! Realm-local frames parked across generator yields or asynchronous jobs.
#![forbid(unsafe_code)]
#![no_std]

use core::future::Future;
use core::mem;
use core::pin::pin;

use frames::{FrameHost, Stack};
use policy::{Budget, Fault, Resource};
use value::{ObjectId, Value};

/// Both views must expose the same stable, exclusively owned slots.
pub trait SuspensionHost<C>: FrameHost<C>
where
    C: Copy,
{
    type Suspensions: AsRef<[Slot<C, Self::Registers>]> + AsMut<[Slot<C, Self::Registers>]>;

    fn suspensions(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::Suspensions, Self::Error>>;
}

/// Each live frame belongs to exactly one object. Moving an entry in this
/// table never changes its guest identity.
pub struct Suspensions<H, C>
where
    H: SuspensionHost<C>,
    C: Copy,
{
    slots: Option<H::Suspensions>,
    capacity: usize,
    len: usize,
}

impl<H, C> Suspensions<H, C>
where
    H: SuspensionHost<C>,
    C: Copy,
{
    pub const fn new() -> Self {
        Self {
            slots: None,
            capacity: 0,
            len: 0,
        }
    }

    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    pub const fn len(&self) -> usize {
        self.len
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Snapshot access in deterministic table order.
    pub fn entry(&self, index: usize) -> Result<Saved<'_, C>, Fault<H::Error>> {
        if index >= self.len {
            return Err(Fault::InvalidState);
        }
        let entry = self
            .live()
            .ok_or(Fault::Capacity)?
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
        pin!(self.insert(host, &mut frame, saved, Resource::SnapshotWork)).await?;
        frame.keep();
        Ok(())
    }

    /// Move the active frame into this table, preserving its live charge.
    pub async fn suspend(
        &mut self,
        host: &H,
        stack: &mut Stack<'_, H, C>,
        owner: ObjectId,
    ) -> Result<C, Fault<H::Error>> {
        pin!(stack.park(async |budget, context, arguments, registers| {
            let image = Saved {
                owner,
                context,
                arguments,
                registers,
            };
            pin!(self.insert(host, budget, image, Resource::Fuel)).await
        }))
        .await
    }

    /// Transfer the charge back to a new stack window. A failed or dropped
    /// request leaves the parked data and the previous caller intact.
    pub async fn resume(
        &mut self,
        host: &H,
        stack: &mut Stack<'_, H, C>,
        owner: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        let index = self
            .find(host, stack.budget(), owner, Resource::Fuel)?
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
        .await
    }

    /// An abrupt completion of a not-yet-started generator skips its body.
    pub fn discard(
        &mut self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
    ) -> Result<(), Fault<H::Error>> {
        let index = self
            .find(host, budget, owner, Resource::Fuel)?
            .ok_or(Fault::InvalidState)?;
        self.remove(host, budget, owner, index, None)?;
        budget.release(Resource::Frames, 1)
    }

    fn live(&self) -> Option<&[Slot<C, H::Registers>]> {
        let all: &[_] = self.slots.as_ref().map_or(&[], AsRef::as_ref);
        if all.len() != self.capacity {
            return None;
        }
        all.get(..self.len)
    }

    fn find(
        &self,
        host: &H,
        budget: &mut Budget,
        owner: ObjectId,
        work: Resource,
    ) -> Result<Option<usize>, Fault<H::Error>> {
        budget.check(host)?;
        for (index, slot) in self.live().ok_or(Fault::Capacity)?.iter().enumerate() {
            budget.charge(host, work, 1)?;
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
        work: Resource,
    ) -> Result<(), Fault<H::Error>> {
        if self.find(host, budget, saved.owner, work)?.is_some() {
            return Err(Fault::InvalidState);
        }
        let len = self.len.checked_add(1).ok_or(Fault::Overflow)?;
        let arguments = saved.arguments.len();
        let total = arguments
            .checked_add(saved.registers.len())
            .ok_or(Fault::Overflow)?;
        budget.charge(host, work, total)?;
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
        if len <= self.capacity {
            let slots = self.slots.as_mut().ok_or(Fault::InvalidState)?.as_mut();
            if slots.len() != self.capacity {
                return Err(Fault::Capacity);
            }
            let slot = slots.get_mut(self.len).ok_or(Fault::Capacity)?;
            memory.charge(host, work, 1)?;
            slot.0 = Some(entry);
        } else {
            let capacity =
                memory.growth::<Slot<C, H::Registers>, _>(self.capacity, len, usize::MAX)?;
            memory.charge(host, work, capacity)?;
            let mut slots =
                pin!(memory.extend_storage(host, capacity, || host.suspensions(capacity))).await?;
            let buffer = slots.as_mut();
            if buffer.len() != capacity {
                return Err(Fault::Capacity);
            }
            for slot in &mut *buffer {
                memory.check(host)?;
                slot.0 = None;
            }
            let (prefix, tail) = buffer
                .split_at_mut_checked(self.len)
                .ok_or(Fault::Capacity)?;
            let last = tail.first_mut().ok_or(Fault::Capacity)?;
            if let Some(old) = &mut self.slots {
                let source = old.as_mut();
                if source.len() != prefix.len() {
                    return Err(Fault::Capacity);
                }
                memory.charge(host, work, source.len())?;
                // Lengths have been checked. Reverse the entire move if
                // cancellation arrives before publication.
                source.swap_with_slice(prefix);
                if let Err(error) = memory
                    .check(host)
                    .and_then(|()| memory.release(Resource::MemoryBytes, size_of_val(source)))
                {
                    source.swap_with_slice(prefix);
                    return Err(error);
                }
            } else {
                memory.check(host)?;
            }
            last.0 = Some(entry);
            self.slots = Some(slots);
            self.capacity = capacity;
        }
        self.len = len;
        memory.keep();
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
        let buffer = self.slots.as_mut().ok_or(Fault::InvalidState)?.as_mut();
        if buffer.len() != self.capacity || index > len {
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
            self.slots = None;
            self.capacity = 0;
        }
        self.len = len;
        Ok(())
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
