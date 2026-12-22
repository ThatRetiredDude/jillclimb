//! Realm-local frames parked across generator yields or asynchronous jobs.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::future::Future;
use core::marker::PhantomData;
use core::mem;
use core::num::NonZeroU32;
use core::pin::pin;
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};

use jillclimb_frames::{
    Frame, FrameStack, RegisterAccess, RegisterBuffer, RegisterHost, Stack, StackHost,
};
use jillclimb_gc::{Gc, Space};
use jillclimb_heap_storage::Metered;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Reservation, Resource, Stop, live};
use jillclimb_registers::{Image, WindowLayout};
use jillclimb_snapshot::{Decoder, Encoder, Reader, SnapshotError, Writer};
use jillclimb_value::{ObjectId, Value};

/// Provide exact, stable, exclusively owned slots for parked guest frames.
/// Handles to argument and register storage remain opaque to this provider.
pub trait SuspensionHost<C, V>: Sync {
    type Suspensions: AsRef<[Slot<C, V>]> + AsMut<[Slot<C, V>]> + Send;
    type Error: Error + Send + 'static;

    fn suspensions(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::Suspensions, Self::Error>> + Send;
}

/// Parking copies a register window and can grow the owner table.
/// Each provider is accessed only after admission of its own request.
pub trait SuspensionAccess<C>: Cancellation + RegisterAccess {
    type Parked: SuspensionHost<C, RegisterBuffer<Self>, Error: Into<Self::StackError>>;

    fn suspension_provider(&self) -> &Self::Parked;
}

/// Verify one parked cursor before reserving its register window.
/// The returned future may borrow the live decoder and spend its budget.
pub trait ContextReader<H, P>: Sync
where
    H: Host,
{
    /// Occupied context in the writer's pre-v35 slot, including its
    /// alignment and the niche used to represent a vacant slot.
    type PreviousContext;

    fn context<R>(
        &self,
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        owner: ObjectId,
        registers: usize,
    ) -> impl Future<Output = Result<P, SnapshotError<H::Error, R::Error>>> + Send
    where
        R: Reader;
}

/// Runtime selection of the two buffer types retained across evaluations.
pub type Suspensions<H, C> = ParkedFrames<
    C,
    RegisterBuffer<H>,
    <<H as SuspensionAccess<C>>::Parked as SuspensionHost<C, RegisterBuffer<H>>>::Suspensions,
>;

pub type SuspensionTrace<'a, H, C> = FrameTrace<
    'a,
    C,
    RegisterBuffer<H>,
    <<H as SuspensionAccess<C>>::Parked as SuspensionHost<C, RegisterBuffer<H>>>::Suspensions,
>;

/// A failed mark leaves the task runnable. Lend only a cursor copy and
/// immutable register windows until the funded relocation consumes this trace.
#[must_use]
pub struct FrameTrace<'a, C, V, S> {
    frames: &'a mut ParkedFrames<C, V, S>,
    key: jillclimb_gc::TraceKey,
}

impl<C, V, S> FrameTrace<'_, C, V, S>
where
    C: Copy,
    V: AsRef<[Value]> + AsMut<[Value]>,
    S: AsRef<[Slot<C, V>]> + AsMut<[Slot<C, V>]>,
{
    pub fn visit(
        &self,
        id: u32,
        gc: &mut Gc<'_>,
        trace: impl FnOnce(Saved<'_, C>, &mut Gc<'_>) -> jillclimb_gc::Result,
    ) -> jillclimb_gc::Result {
        self.key.visit(id, gc, |gc| {
            let i = usize::try_from(id).map_err(|_| Fault::Overflow)?;
            let saved = self.frames.entry(i)?;
            gc.object(saved.owner)?;
            for &value in saved.arguments {
                gc.check()?;
                gc.value(value)?;
            }
            trace(saved, gc)
        })
    }

    /// Only the VM can decode private indices in saved registers.
    /// Once rewriting starts, a failed collection retires any remaining
    /// images with their task. Their indices can no longer be interpreted.
    pub fn compact(
        self,
        gc: &mut Gc<'_>,
        budget: &mut Budget,
        trace: impl FnMut(&mut C, &mut [Value], &mut Gc<'_>) -> jillclimb_gc::Result,
    ) -> jillclimb_gc::Result {
        if !self.key.planned(gc) {
            return Err(Fault::InvalidState);
        }
        self.frames.relocate(gc, budget, trace)
    }
}

/// Each live frame belongs to exactly one object. Moving an entry in this
/// table never changes its guest identity.
pub struct ParkedFrames<C, V, S> {
    slots: Metered<S>,
    rows: Rows,
    len: usize,
    blocks: fn(&C) -> bool,
    blockers: usize,
    slot: PhantomData<fn() -> Slot<C, V>>,
}

impl<C, V, S> ParkedFrames<C, V, S> {
    pub const fn new() -> Self {
        Self::tracking(|_| false)
    }

    /// Classify a context when it enters or leaves the table. Failed
    /// transfers must preserve both the frame and its blocker count.
    pub const fn tracking(blocks: fn(&C) -> bool) -> Self {
        Self {
            blocks,
            blockers: 0,
            slots: Metered::empty(),
            rows: Rows::NONE,
            len: 0,
            slot: PhantomData,
        }
    }

    pub const fn blocked(&self) -> bool {
        self.blockers != 0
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
}

impl<C, V, S> ParkedFrames<C, V, S>
where
    C: Copy,
    V: AsRef<[Value]>,
    S: AsRef<[Slot<C, V>]>,
{
    /// Snapshot access in deterministic table order.
    pub fn entry(&self, index: usize) -> Result<Saved<'_, C>, Fault<Infallible>> {
        self.laid_out(index).map(|(image, _)| image)
    }

    fn laid_out(&self, index: usize) -> Result<(Saved<'_, C>, WindowLayout), Fault<Infallible>> {
        if index >= self.len {
            return Err(Fault::InvalidState);
        }
        let entry = self
            .slots
            .read()?
            .get(index)
            .ok_or(Fault::Capacity)?
            .live(self.rows, index)?;
        Ok((entry.saved()?, entry.image.layout()))
    }
}

impl<C, V, S> ParkedFrames<C, V, S>
where
    C: Copy,
    V: AsRef<[Value]> + AsMut<[Value]>,
    S: AsRef<[Slot<C, V>]> + AsMut<[Slot<C, V>]>,
{
    /// The caller validates the code location, owner, lexical environment and
    /// all guest references before supplying this image from a snapshot.
    pub async fn restore<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        saved: Saved<'_, C>,
    ) -> Result<(), Fault<H::StackError>>
    where
        H: SuspensionAccess<
                C,
                Values: RegisterHost<Registers = V>,
                Parked: SuspensionHost<C, V, Suspensions = S>,
            >,
    {
        let mut frame = budget
            .reserve_live(host, live::Frames, 1)
            .map_err(Stop::fault)?;
        let retired = pin!(self.insert(host, &mut frame, saved, TransferWork::Restore)).await?;
        frame.keep();
        drop(retired);
        budget.poll(host).map_err(Stop::fault)
    }

    /// Move the active frame into this table, preserving its live charge.
    pub async fn suspend<H, F>(
        &mut self,
        host: &H,
        stack: &mut FrameStack<'_, C, F, V, H::StackError>,
        owner: ObjectId,
    ) -> Result<C, Fault<H::StackError>>
    where
        H: SuspensionAccess<
                C,
                Values: RegisterHost<Registers = V>,
                Parked: SuspensionHost<C, V, Suspensions = S>,
            >,
        F: AsRef<[Frame<C>]> + AsMut<[Frame<C>]>,
    {
        let mut retired = Metered::empty();
        let context = pin!(stack.park(async |budget, context, arguments, registers| {
            let image = Saved {
                owner,
                context,
                arguments,
                registers,
            };
            retired = pin!(self.insert(host, budget, image, TransferWork::Guest)).await?;
            Ok(())
        }))
        .await?;
        drop(retired);
        // Retiring host storage can cancel after a move has committed.
        // Finish transferring the charge before reporting terminal failure.
        stack.budget().poll(host).map_err(Stop::fault)?;
        Ok(context)
    }

    /// Move the charge into a stack window. A refused or dropped reservation
    /// preserves the parked frame. Cancellation during retirement is terminal
    /// and the new window owns the transferred charge until stack cleanup.
    pub async fn resume<H>(
        &mut self,
        host: &H,
        stack: &mut Stack<'_, H, C>,
        owner: ObjectId,
    ) -> Result<(), Fault<H::StackError>>
    where
        H: StackHost<C>,
    {
        let index = self
            .find(host, stack.budget(), owner, TransferWork::Guest)
            .map_err(Fault::widen)?
            .ok_or(Fault::InvalidState)?;
        let (saved, layout) = self.laid_out(index).map_err(Fault::widen)?;
        if saved.owner != owner {
            return Err(Fault::InvalidState);
        }
        let context = saved.context;

        let mut storage = None;
        pin!(stack.resume(host, context, layout, |target| {
            let removed = self
                .remove(owner, index, |entry, retired| {
                    target.transfer(
                        host,
                        retired,
                        entry.image.layout(),
                        entry.image.read().ok_or(Fault::Capacity)?,
                    )
                })
                .map_err(Fault::widen)?;
            storage = Some((removed.image, removed.slots));
            Ok(removed.done)
        }))
        .await?;
        drop(storage);
        stack.budget().poll(host).map_err(Stop::fault)
    }

    /// An abrupt completion of a not-yet-started generator skips its body.
    pub fn discard(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        owner: ObjectId,
    ) -> Result<(), Fault<Infallible>> {
        let removed = self.remove_initial(host, budget, owner)?;
        drop(removed.image);
        drop(removed.slots);
        removed.done.finish(host)
    }

    /// The heap lends the phase, payer and owner together. Only the matching
    /// parked record can commit the transition.
    pub fn close<H, T>(
        &mut self,
        close: jillclimb_generator_close::GeneratorClose<'_, H, T>,
    ) -> Result<(), Fault<H::Error>>
    where
        H: Host,
        T: Copy,
    {
        jillclimb_generator_close::retire(close, |host, budget, owner| {
            let removed = self.remove_initial(host, budget, owner)?;
            Ok((removed.done, (removed.image, removed.slots)))
        })
    }

    fn remove_initial<'a>(
        &mut self,
        host: &impl Cancellation,
        budget: &'a mut Budget,
        owner: ObjectId,
    ) -> Result<Removed<jillclimb_policy::RetiredFrame<'a>, V, S>, Fault<Infallible>> {
        let index = self
            .find(host, budget, owner, TransferWork::Guest)?
            .ok_or(Fault::InvalidState)?;
        self.remove(owner, index, |_, retired| {
            budget.poll(host).map_err(Stop::fault)?;
            budget.memory_refund(retired)?.discard_frame()
        })
    }

    fn find(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        owner: ObjectId,
        work: TransferWork,
    ) -> Result<Option<usize>, Fault<Infallible>> {
        budget.poll(host).map_err(Stop::fault)?;
        self.slots.check_payer(budget)?;
        self.lookup(owner, || work.charge(host, budget, 1).map_err(Stop::fault))
    }

    fn lookup<E, F>(
        &self,
        owner: ObjectId,
        mut charge: impl FnMut() -> Result<(), E>,
    ) -> Result<Option<usize>, E>
    where
        E: From<Fault<F>>,
    {
        let slots = self.slots.read()?.get(..self.len).ok_or(Fault::Capacity)?;
        for (index, slot) in slots.iter().enumerate() {
            charge()?;
            if slot.live(self.rows, index)?.owner == owner {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    async fn insert<H>(
        &mut self,
        host: &H,
        budget: &mut Budget,
        saved: Saved<'_, C>,
        work: TransferWork,
    ) -> Result<Metered<S>, Fault<H::StackError>>
    where
        H: SuspensionAccess<
                C,
                Values: RegisterHost<Registers = V>,
                Parked: SuspensionHost<C, V, Suspensions = S>,
            >,
    {
        let plan = match self.admit_window(host, budget, work, &saved) {
            Ok(plan) => plan,
            Err(error) => return Err(error.widen()),
        };
        let total = plan.window.slots();
        let (values, mut memory) = match pin!(budget.storage(host, total, || {
            host.register_provider().registers(total)
        }))
        .await
        {
            Ok(reservation) => reservation,
            Err(error) => return Err(error.map_host(Into::into)),
        };
        let mut image = Image::new(plan.window, values);
        let capacity =
            match self.stage_window(host, &mut memory, work, &saved, plan.len, &mut image) {
                Ok(capacity) => capacity,
                Err(error) => return Err(error.widen()),
            };
        let entry = Entry {
            owner: saved.owner,
            children: [None; 2],
            context: saved.context,
            image,
        };
        let blockers = self
            .blockers
            .checked_add(usize::from((self.blocks)(&entry.context)))
            .ok_or(Fault::Overflow)?;
        let result = if let Some(capacity) = capacity {
            let slots = match pin!(Metered::extend(host, &mut memory, capacity, || {
                host.suspension_provider().suspensions(capacity)
            }))
            .await
            {
                Ok(slots) => slots,
                Err(error) => return Err(error.map_host(Into::into)),
            };
            self.extend(host, &mut memory, work, entry, slots)
        } else {
            self.append(entry, || work.charge(host, &mut memory, 1))
                .map(|()| Metered::empty())
        };
        let retired = result.map_err(Fault::widen)?;
        self.blockers = blockers;
        self.len = plan.len;
        memory.keep();
        Ok(retired)
    }

    /// Finish all owner and window checks before requesting register storage.
    fn admit_window(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        work: TransferWork,
        saved: &Saved<'_, C>,
    ) -> Result<Insertion, Fault<Infallible>> {
        if self.find(host, budget, saved.owner, work)?.is_some() {
            return Err(Fault::InvalidState);
        }
        let len = self.len.checked_add(1).ok_or(Fault::Overflow)?;
        let window = WindowLayout::new(saved.arguments.len(), saved.registers.len())
            .ok_or(Fault::Overflow)?;
        work.charge(host, budget, window.slots())
            .map_err(Stop::fault)?;
        Ok(Insertion { len, window })
    }

    /// Stage both parts of one checked view before charging table growth.
    fn stage_window(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        work: TransferWork,
        saved: &Saved<'_, C>,
        len: usize,
        image: &mut Image<V>,
    ) -> Result<Option<usize>, Fault<Infallible>> {
        let (arguments, registers) = image.write().ok_or(Fault::Capacity)?;
        for (dst, src) in arguments
            .iter_mut()
            .zip(saved.arguments)
            .chain(registers.iter_mut().zip(saved.registers))
        {
            budget.poll(host).map_err(Stop::fault)?;
            *dst = *src;
        }
        if len <= self.capacity() {
            return Ok(None);
        }
        let capacity = budget.growth::<Slot<C, V>, _>(self.capacity(), len, usize::MAX)?;
        work.charge(host, budget, capacity).map_err(Stop::fault)?;
        Ok(Some(capacity))
    }

    /// Once transfer succeeds, publish the new owner without another host view.
    fn extend(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        work: TransferWork,
        entry: Entry<C, V>,
        mut slots: Metered<S>,
    ) -> Result<Metered<S>, Fault<Infallible>> {
        let rows = Rows::issue(slots.capacity())?;
        let buffer = Slot::<C, _>::prepare_table(host, budget, &mut slots, rows)?;
        let (prefix, tail) = buffer
            .split_at_mut_checked(self.len)
            .ok_or(Fault::Capacity)?;
        let last = tail.first_mut().ok_or(Fault::Capacity)?;
        self.transfer(host, budget, work, prefix)?;
        last.entry = Some(entry);
        self.rows = rows;
        Ok(mem::replace(&mut self.slots, slots))
    }

    /// Make the last budget check after obtaining the destination slot.
    fn append(
        &mut self,
        entry: Entry<C, V>,
        charge: impl FnOnce() -> Result<(), Stop>,
    ) -> Result<(), Fault<Infallible>> {
        let table = self.slots.write()?;
        let slot = table.get_mut(self.len).ok_or(Fault::Capacity)?;
        slot.check(self.rows, self.len)?;
        if slot.entry.is_some() {
            return Err(Fault::InvalidState);
        }
        charge().map_err(Stop::fault)?;
        slot.entry = Some(entry);
        Ok(())
    }

    /// Move existing owners only after validating the new tail. Publication
    /// of the replacement table must be infallible after this returns.
    fn transfer(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        work: TransferWork,
        prefix: &mut [Slot<C, V>],
    ) -> Result<(), Fault<Infallible>> {
        if self.capacity() == 0 {
            return budget.poll(host).map_err(Stop::fault);
        }
        let source = self.slots.write()?;
        if source.len() != prefix.len() {
            return Err(Fault::Capacity);
        }
        work.charge(host, budget, source.len())
            .map_err(Stop::fault)?;
        for (index, slot) in source.iter().enumerate() {
            slot.live(self.rows, index)?;
        }
        // Poll the host and admit the refund with both checked views
        // borrowed. An unwinding poll still leaves every owner in place.
        budget.poll(host).map_err(Stop::fault)?;
        budget.release(live::MemoryBytes, size_of_val(source))?;
        for (old, new) in source.iter_mut().zip(prefix) {
            mem::swap(&mut old.entry, &mut new.entry);
        }
        Ok(())
    }

    fn remove<T>(
        &mut self,
        owner: ObjectId,
        index: usize,
        transfer: impl FnOnce(&Entry<C, V>, usize) -> Result<T, Fault<Infallible>>,
    ) -> Result<Removed<T, V, S>, Fault<Infallible>> {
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
        last.live(self.rows, len)?;
        let entry = removed.live(self.rows, index)?;
        if entry.owner != owner {
            return Err(Fault::InvalidState);
        }
        let blockers = self
            .blockers
            .checked_sub(usize::from((self.blocks)(&entry.context)))
            .ok_or(Fault::InvalidState)?;
        let bytes = entry.retired_bytes(table_bytes)?;
        let done = transfer(entry, bytes)?;
        if let Some(slot) = moved {
            mem::swap(&mut slot.entry, &mut last.entry)
        }
        let image = last.entry.take().map(|entry| entry.image);
        self.blockers = blockers;
        self.len = len;
        let slots = (len == 0).then(|| mem::replace(&mut self.slots, Metered::empty()));
        Ok(Removed { done, image, slots })
    }
}

impl<C, V, S> ParkedFrames<C, V, S>
where
    V: AsRef<[Value]>,
    S: AsRef<[Slot<C, V>]>,
    C: Copy,
{
    /// Preserve order and retained capacity. The VM supplies the codec for
    /// the guest cursor and checks which activation kinds may be parked.
    pub fn write_snapshot<H, W>(
        &self,
        out: &mut Encoder<'_, H, W>,
        context: impl Fn(
            &mut Encoder<'_, H, W>,
            &Saved<'_, C>,
        ) -> Result<(), SnapshotError<H::Error, W::Error>>,
    ) -> Result<(), SnapshotError<H::Error, W::Error>>
    where
        H: Host,
        W: Writer,
    {
        self.slots.check_payer(out.budget())?;
        out.begin("suspensions")?;
        out.named_size("capacity", self.capacity())?;
        out.named_size("count", self.len)?;
        for index in 0..self.len {
            let saved = self.entry(index).map_err(Fault::widen)?;
            out.begin("frame")?;
            out.named_u32("owner_id", saved.owner.index())?;
            out.named_size("argument_count", saved.arguments.len())?;
            out.named_size("register_count", saved.registers.len())?;
            context(out, &saved)?;
            for &value in saved.arguments {
                out.named_value("argument", value)?;
            }
            for &value in saved.registers {
                out.named_value("register", value)?;
            }
            out.end()?;
        }
        out.end()
    }
}

impl<C, V, S> ParkedFrames<C, V, S>
where
    C: Copy,
    V: AsRef<[Value]> + AsMut<[Value]>,
    S: AsRef<[Slot<C, V>]> + AsMut<[Slot<C, V>]>,
{
    pub fn gc_trace(
        &mut self,
        gc: &mut Gc<'_>,
        generator: impl Fn(&C) -> Option<ObjectId>,
    ) -> jillclimb_gc::Result<FrameTrace<'_, C, V, S>> {
        let key = gc.bind(Space::Suspension, self.len)?;
        for i in 0..self.len {
            gc.check()?;
            let frame = self.entry(i)?;
            let id = u32::try_from(i).map_err(|_| Fault::Overflow)?;
            gc.link(Space::Heap, frame.owner.index(), Space::Suspension, id)?;
            if let Some(other) = generator(&frame.context)
                && other != frame.owner
            {
                gc.link(Space::Heap, other.index(), Space::Suspension, id)?;
            }
        }
        Ok(FrameTrace { frames: self, key })
    }

    fn relocate(
        &mut self,
        gc: &mut Gc<'_>,
        budget: &mut Budget,
        mut trace: impl FnMut(&mut C, &mut [Value], &mut Gc<'_>) -> jillclimb_gc::Result,
    ) -> jillclimb_gc::Result {
        let slots = self.slots.write_funded(gc.cancellation(), budget)?;
        let rows = self.rows;
        for i in 0..self.len {
            gc.check_budget(budget)?;
            let id = u32::try_from(i).map_err(|_| Fault::Overflow)?;
            if gc.mapped(Space::Suspension, id)?.is_none() {
                continue;
            }
            let frame = slots.get_mut(i).ok_or(Fault::Capacity)?.edit(rows, i)?;
            let (args, regs) = frame.image.write().ok_or(Fault::Capacity)?;
            let owner = gc.object(frame.owner)?;
            // Withdraw the row stamps before any image changes. An error
            // or unwind must never expose a mix of old and relocated IDs.
            self.rows = Rows::NONE;
            frame.owner = owner;
            for value in args {
                gc.check_budget(budget)?;
                *value = gc.value(*value)?;
            }
            trace(&mut frame.context, regs, gc)?;
        }
        let table_bytes = size_of_val(slots);
        let mut len = 0usize;
        let mut blockers = 0usize;
        for i in 0..self.len {
            gc.check_budget(budget)?;
            let id = u32::try_from(i).map_err(|_| Fault::Overflow)?;
            let slot = slots.get_mut(i).ok_or(Fault::Capacity)?;
            let frame = slot.live(rows, i)?;
            if gc.mapped(Space::Suspension, id)?.is_some() {
                blockers = blockers
                    .checked_add(usize::from((self.blocks)(&frame.context)))
                    .ok_or(Fault::Overflow)?;
                // The first pass withdrew the stamps. Move only the payload.
                let entry = slot.entry.take();
                slots.get_mut(len).ok_or(Fault::Capacity)?.entry = entry;
                len = len.checked_add(1).ok_or(Fault::Overflow)?;
            } else {
                let empty = len == 0 && i.checked_add(1) == Some(self.len);
                let bytes = frame.retired_bytes(if empty { table_bytes } else { 0 })?;
                let retired = budget.memory_refund(bytes)?.discard_frame()?;
                self.rows = Rows::NONE;
                let frame = slot.entry.take();
                if empty {
                    // Detach both owners before either host destructor runs.
                    self.blockers = 0;
                    self.len = 0;
                    let table = mem::replace(&mut self.slots, Metered::empty());
                    drop((frame, table));
                    return retired.finish(gc.cancellation());
                }
                drop(frame);
                retired.finish(gc.cancellation())?;
            }
        }
        self.rows = rows;
        self.blockers = blockers;
        self.len = len;
        Ok(())
    }

    /// Check generator and frame identities, then replace the scratch indexes with
    /// a permutation grouped by program. All passes use the same live rows.
    pub fn group_by<H, R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        generator: fn(&C) -> Option<u32>,
        base: fn(&C) -> Option<u32>,
        program: impl Fn(&C) -> Option<u32>,
    ) -> Result<Grouped<'_, C, V>, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        if self
            .slots
            .payer()
            .is_some_and(|payer| !input.is_receiver(payer))
        {
            return Err(SnapshotError::Invalid);
        }
        input.check()?;
        let slots = self
            .slots
            .write()?
            .get_mut(..self.len)
            .ok_or(Fault::Capacity)?;
        for key in [generator, base] {
            let mut index = Index::new(self.rows);
            for at in 0..slots.len() {
                input.check()?;
                let entry = slots
                    .get_mut(at)
                    .ok_or(SnapshotError::Invalid)?
                    .edit(self.rows, at)?;
                entry.children = [None; 2];
                if let Some(id) = key(&entry.context) {
                    index.insert(input, slots, at, id, |prior| key(&prior.context))?;
                }
            }
        }
        for (i, slot) in slots.iter_mut().enumerate() {
            input.check()?;
            let entry = slot.edit(self.rows, i)?;
            // u32::MAX cannot be a valid ordinal in a u32-sized table.
            let group = program(&entry.context).unwrap_or(u32::MAX);
            let index = u32::try_from(i).map_err(|_| Fault::Overflow)?;
            entry.children = [NonZeroU32::new(group), NonZeroU32::new(index)];
        }
        jillclimb_index_sort::sort(
            slots,
            |slot| Some(&mut slot.entry.as_mut()?.children),
            |a, b| {
                input.check()?;
                Ok::<_, SnapshotError<H::Error, R::Error>>(a.cmp(&b))
            },
        )?;
        input.check()?;
        Ok(Grouped { slots })
    }

    /// A realm can verify each continuation with temporary host storage
    /// before reserving its window. Links to other frames are checked against
    /// the already validated prefix while both reservations are still armed.
    pub async fn read_snapshot<H, R, P, D>(
        host: &H,
        budget: &mut Budget,
        input: &mut Decoder<'_, H, R>,
        reader: &D,
        blocks: fn(&C) -> bool,
        admit: impl Fn(
            &mut Decoder<'_, H, R>,
            &Self,
            Saved<'_, P>,
        ) -> Result<C, SnapshotError<H::Error, R::Error>>
        + Send,
    ) -> Result<Self, SnapshotError<H::Error, R::Error>>
    where
        H: Host
            + SuspensionAccess<
                C,
                StackError = <H as Host>::Error,
                Values: RegisterHost<Registers = V>,
                Parked: SuspensionHost<C, V, Suspensions = S>,
            >,
        R: Reader,
        D: ContextReader<H, P>,
    {
        let Table {
            capacity,
            len,
            mut frames,
        } = match Self::admit_table::<H, R, D::PreviousContext>(host, budget, input) {
            Ok(Some(table)) => table,
            Ok(None) => return Ok(Self::tracking(blocks)),
            Err(error) => return Err(error),
        };
        let (mut slots, mut memory) =
            match pin!(Metered::reserve(host, &mut frames, capacity, || {
                host.suspension_provider().suspensions(capacity)
            }))
            .await
            {
                Ok(reservation) => reservation,
                Err(error) => return Err(error.map_host(Into::into).into()),
            };
        let rows = Rows::issue(slots.capacity())?;
        if let Err(error) = Slot::<C, _>::prepare_table(host, &mut memory, &mut slots, rows) {
            return Err(error.widen().into());
        }
        let mut staged = Self {
            blocks,
            blockers: 0,
            slots,
            rows,
            len: 0,
            slot: PhantomData,
        };
        let mut owners = Index::new(rows);
        for next_len in 1..=len {
            input.begin("frame")?;
            let header = staged.read_header(input, &mut owners)?;
            // Forward the cursor or error directly. Both can be large in a
            // concrete host, so avoid extra copies in the polling frame.
            let context = match pin!(reader.context(
                host,
                &mut memory,
                input,
                header.owner,
                header.registers
            ))
            .await
            {
                Ok(context) => context,
                Err(error) => return Err(error),
            };
            let window = header.window(&memory, input)?;
            let total = window.slots();
            let values = match pin!(memory.extend_storage(host, total, || {
                host.register_provider().registers(total)
            }))
            .await
            {
                Ok(values) => values,
                Err(error) => return Err(error.map_host(Into::into).into()),
            };
            let entry = Entry {
                owner: header.owner,
                children: [None; 2],
                context,
                image: Image::new(window, values),
            };
            staged.read_entry(input, entry, &admit, || memory.poll(host))?;
            input.end()?;
            staged.len = next_len;
        }
        input.end()?;
        if let Err(stop) = memory.poll(host) {
            return Err(stop.fault().into());
        }
        memory.keep();
        frames.keep();
        Ok(staged)
    }

    /// Decode and admit through a single writable view. Check cancellation
    /// after obtaining the destination slot and before committing this entry.
    fn read_entry<H, R, P>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        mut entry: Entry<P, V>,
        admit: impl FnOnce(
            &mut Decoder<'_, H, R>,
            &Self,
            Saved<'_, P>,
        ) -> Result<C, SnapshotError<H::Error, R::Error>>,
        poll: impl FnOnce() -> Result<(), Stop>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let (arguments, registers) = entry.image.write().ok_or(Fault::Capacity)?;
        for value in arguments.iter_mut() {
            *value = input.named_value("argument")?;
        }
        for value in registers.iter_mut() {
            *value = input.named_value("register")?;
        }
        let context = admit(
            input,
            self,
            Saved {
                owner: entry.owner,
                context: entry.context,
                arguments,
                registers,
            },
        )?;
        let entry = Entry {
            owner: entry.owner,
            children: entry.children,
            context,
            image: entry.image,
        };
        let blockers = self
            .blockers
            .checked_add(usize::from((self.blocks)(&entry.context)))
            .ok_or(Fault::Overflow)?;
        self.append(entry, poll).map_err(Fault::widen)?;
        self.blockers = blockers;
        Ok(())
    }

    /// Reject duplicates before decoding either window length.
    fn read_header<H, R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        owners: &mut Index,
    ) -> Result<Header, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let owner = ObjectId::new(input.named_u32("owner_id")?);
        owners.insert(
            input,
            self.slots.write()?,
            self.len,
            owner.index(),
            |entry| Some(entry.owner.index()),
        )?;
        let arguments = input.named_size("argument_count")?;
        let registers = input.named_size("register_count")?;
        Ok(Header {
            owner,
            arguments,
            registers,
        })
    }

    /// Check the table dimensions against the checkpoint before reserving frames.
    fn admit_table<'a, H, R, Previous>(
        host: &H,
        budget: &'a mut Budget,
        input: &mut Decoder<'_, H, R>,
    ) -> Result<Option<Table<'a>>, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        input.begin("suspensions")?;
        let capacity = input.named_size("capacity")?;
        let len = input.named_size("count")?;
        if capacity < len
            || (len == 0 && capacity != 0)
            || budget.used(Resource::Frames) != 0
            || input.expected(Resource::Frames) != len
        {
            return Err(SnapshotError::Invalid);
        }
        if len == 0 {
            input.end()?;
            return Ok(None);
        }
        // Each frame needs an owner and two lengths before its cursor and values.
        input.require_remaining(len.checked_mul(20).ok_or(SnapshotError::Invalid)?)?;
        // The host's register buffer can affect alignment. Measure all slot
        // layouts rather than assuming the index always costs eight bytes.
        input.require_frame_table::<Option<PreviousEntry<Previous, V, ()>>, Option<PreviousEntry<Previous, V, [Option<NonZeroU32>; 2]>>, Slot<C, V>>(budget, capacity)?;
        let frames = budget.reserve(host, live::Frames, len)?;
        input.check()?;
        Ok(Some(Table {
            capacity,
            len,
            frames,
        }))
    }
}

impl<C, V, S> Default for ParkedFrames<C, V, S> {
    fn default() -> Self {
        Self::new()
    }
}

/// The completed permutation borrows the exact live slice that was sorted.
/// Its scratch words cannot become uniqueness links during verification.
pub struct Grouped<'a, C, V> {
    slots: &'a mut [Slot<C, V>],
}

impl<C, V> Grouped<'_, C, V>
where
    C: Copy,
    V: AsRef<[Value]>,
{
    pub const fn count(&self) -> usize {
        self.slots.len()
    }

    pub fn grouped_entry(&self, at: usize) -> Result<Saved<'_, C>, Fault<Infallible>> {
        let [_, index] = self
            .slots
            .get(at)
            .and_then(|slot| slot.entry.as_ref())
            .ok_or(Fault::Capacity)?
            .children;
        let index =
            usize::try_from(index.map_or(0, NonZeroU32::get)).map_err(|_| Fault::Overflow)?;
        self.slots
            .get(index)
            .and_then(|slot| slot.entry.as_ref())
            .ok_or(Fault::InvalidState)?
            .saved()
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
pub struct Slot<C, R> {
    row: u64,
    entry: Option<Entry<C, R>>,
}

impl<C, R> Slot<C, R> {
    /// Clear the new backing store and return the same checked view for transfer.
    fn prepare_table<'a, S>(
        host: &impl Cancellation,
        memory: &mut Budget,
        slots: &'a mut Metered<S>,
        rows: Rows,
    ) -> Result<&'a mut [Self], Fault<Infallible>>
    where
        S: AsRef<[Self]> + AsMut<[Self]>,
    {
        let buffer = slots.write()?;
        for (index, slot) in buffer.iter_mut().enumerate() {
            memory.poll(host).map_err(Stop::fault)?;
            if slot.entry.is_some() {
                return Err(Fault::InvalidState);
            }
            slot.row = rows.at(index)?;
        }
        Ok(buffer)
    }

    fn check<E>(&self, rows: Rows, index: usize) -> Result<(), Fault<E>> {
        if self.row != rows.at(index)? {
            return Err(Fault::InvalidState);
        }
        Ok(())
    }

    fn live<E>(&self, rows: Rows, index: usize) -> Result<&Entry<C, R>, Fault<E>> {
        self.check(rows, index)?;
        self.entry.as_ref().ok_or(Fault::InvalidState)
    }

    fn edit<E>(&mut self, rows: Rows, index: usize) -> Result<&mut Entry<C, R>, Fault<E>> {
        self.check(rows, index)?;
        self.entry.as_mut().ok_or(Fault::InvalidState)
    }
}

impl<C, R> Default for Slot<C, R> {
    fn default() -> Self {
        Self {
            row: 0,
            entry: None,
        }
    }
}

/// Object IDs are realm local. Reserve disjoint row numbers for each host
/// allocation, including a fresh table on restore. Entries can move inside
/// the core while the opaque slot stays bound to its admitted position.
#[derive(Clone, Copy)]
struct Rows(u64);

impl Rows {
    const NONE: Self = Self(0);

    fn issue<E>(count: usize) -> Result<Self, Fault<E>> {
        static LEFT: AtomicU64 = AtomicU64::new(u64::MAX);
        let count = u64::try_from(count).map_err(|_| Fault::Overflow)?;
        LEFT.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(count))
            .map(Self)
            .map_err(|_| Fault::Overflow)
    }

    fn at<E>(self, index: usize) -> Result<u64, Fault<E>> {
        let index = u64::try_from(index).map_err(|_| Fault::Overflow)?;
        self.0
            .checked_sub(index)
            .filter(|n| *n != 0)
            .ok_or(Fault::InvalidState)
    }
}

/// Digital search over exact 32-bit identities. At most 32 links
/// can separate the root from a record, even for adversarial order.
struct Index {
    rows: Rows,
    root: Option<usize>,
}

impl Index {
    const fn new(rows: Rows) -> Self {
        Self { rows, root: None }
    }

    fn insert<H, R, C, V>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        slots: &mut [Slot<C, V>],
        at: usize,
        key: u32,
        read: impl Fn(&Entry<C, V>) -> Option<u32>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let Some(mut current) = self.root else {
            self.root = Some(at);
            return Ok(());
        };
        let mut bits = key;
        for _ in 0..=u32::BITS {
            input.check()?;
            let node = slots
                .get_mut(current)
                .ok_or(Fault::Capacity)?
                .edit(self.rows, current)?;
            let value = read(node).ok_or(SnapshotError::Invalid)?;
            if value == key {
                return Err(SnapshotError::Invalid);
            }
            let link = node
                .children
                .get_mut(usize::from(bits & 1 != 0))
                .ok_or(Fault::InvalidState)?;
            let Some(child) = *link else {
                *link = Some(
                    u32::try_from(at)
                        .ok()
                        .and_then(NonZeroU32::new)
                        .ok_or(SnapshotError::Invalid)?,
                );
                return Ok(());
            };
            current = usize::try_from(child.get()).map_err(|_| Fault::Overflow)?;
            bits >>= 1;
        }
        Err(SnapshotError::Invalid)
    }
}

struct Insertion {
    len: usize,
    window: WindowLayout,
}

#[expect(
    dead_code,
    reason = "layout before v35 bound the register image and table row"
)]
struct PreviousEntry<C, R, Links> {
    owner: ObjectId,
    children: Links,
    context: C,
    window: WindowLayout,
    values: R,
}

struct Entry<C, R> {
    owner: ObjectId,
    // Restore-only scratch: links (children are later rows), then a permutation.
    children: [Option<NonZeroU32>; 2],
    context: C,
    image: Image<R>,
}

impl<C, V> Entry<C, V>
where
    C: Copy,
    V: AsRef<[Value]>,
{
    fn retired_bytes(&self, table_bytes: usize) -> Result<usize, Fault<Infallible>> {
        self.image
            .layout()
            .slots()
            .checked_mul(size_of::<Value>())
            .and_then(|n| n.checked_add(table_bytes))
            .ok_or(Fault::Overflow)
    }

    fn saved(&self) -> Result<Saved<'_, C>, Fault<Infallible>> {
        let (arguments, registers) = self
            .image
            .layout()
            .split(self.image.read().ok_or(Fault::Capacity)?)
            .ok_or(Fault::Capacity)?;
        Ok(Saved {
            owner: self.owner,
            context: self.context,
            arguments,
            registers,
        })
    }
}

/// Restoring a saved frame must preserve spent guest fuel.
#[derive(Clone, Copy)]
enum TransferWork {
    Guest,
    Restore,
}

impl TransferWork {
    fn charge(
        self,
        host: &impl Cancellation,
        budget: &mut Budget,
        units: usize,
    ) -> Result<(), Stop> {
        match self {
            Self::Guest => budget.spend(host, Resource::Fuel, units),
            Self::Restore => budget.poll(host),
        }
    }
}

/// The nonempty dimensions and the live charge for every frame to decode.
struct Table<'a> {
    capacity: usize,
    len: usize,
    frames: Reservation<'a, live::Frames>,
}

/// Snapshot dimensions precede the cursor. Their storage requirements can
/// only be checked against the remaining budgets after reading that cursor.
struct Header {
    owner: ObjectId,
    arguments: usize,
    registers: usize,
}

impl Header {
    fn window<H, R>(
        &self,
        memory: &Budget,
        input: &Decoder<'_, H, R>,
    ) -> Result<WindowLayout, SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let window =
            WindowLayout::new(self.arguments, self.registers).ok_or(SnapshotError::Invalid)?;
        let total = window.slots();
        input.require_remaining(total)?;
        input.require_memory(
            memory,
            total
                .checked_mul(size_of::<Value>())
                .ok_or(SnapshotError::Invalid)?,
        )?;
        Ok(window)
    }
}

/// Keep host destructors outside the stack's refund and publication interval.
struct Removed<T, V, S> {
    done: T,
    image: Option<Image<V>>,
    slots: Option<Metered<S>>,
}
