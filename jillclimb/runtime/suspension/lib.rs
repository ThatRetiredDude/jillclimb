//! Realm-local frames parked across generator yields or asynchronous jobs.
#![no_std]

use core::convert::Infallible;
use core::error::Error;
use core::future::Future;
use core::marker::PhantomData;
use core::mem;
use core::num::NonZeroU32;
use core::pin::pin;

use jillclimb_frames::{
    Frame, FrameStack, RegisterAccess, RegisterBuffer, RegisterHost, Stack, StackHost,
};
use jillclimb_gc::{Gc, Space};
use jillclimb_heap_storage::Storage;
use jillclimb_policy::{Budget, Cancellation, Fault, Host, Reservation, Resource, Stop};
use jillclimb_registers::WindowLayout;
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
pub trait ContextReader<H, C>: Sync
where
    H: Host,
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

/// Runtime selection of the two buffer types retained across evaluations.
pub type Suspensions<H, C> = ParkedFrames<
    C,
    RegisterBuffer<H>,
    <<H as SuspensionAccess<C>>::Parked as SuspensionHost<C, RegisterBuffer<H>>>::Suspensions,
>;

/// Each live frame belongs to exactly one object. Moving an entry in this
/// table never changes its guest identity.
pub struct ParkedFrames<C, V, S> {
    slots: Storage<S>,
    len: usize,
    slot: PhantomData<fn() -> Slot<C, V>>,
}

impl<C, V, S> ParkedFrames<C, V, S> {
    pub const fn new() -> Self {
        Self {
            slots: Storage::empty(),
            len: 0,
            slot: PhantomData,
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
}

impl<C, V, S> ParkedFrames<C, V, S>
where
    C: Copy,
    V: AsRef<[Value]>,
    S: AsRef<[Slot<C, V>]>,
{
    /// Check for a snapshot blocker without copying cursors, reading
    /// register windows or charging the guest for the scan.
    pub fn any_context<H>(
        &self,
        host: &H,
        matches: impl Fn(&C) -> bool,
    ) -> Result<bool, Fault<H::Error>>
    where
        H: Host,
    {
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
    pub fn entry(&self, index: usize) -> Result<Saved<'_, C>, Fault<Infallible>> {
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
        let (arguments, registers) = entry
            .window
            .split(entry.values.as_ref())
            .ok_or(Fault::Capacity)?;
        Ok(Saved {
            owner: entry.owner,
            context: entry.context,
            arguments,
            registers,
        })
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
            .reserve_live(host, Resource::Frames, 1)
            .map_err(Stop::fault)?;
        pin!(self.insert(host, &mut frame, saved, TransferWork::Restore)).await?;
        frame.keep();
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
        let saved = self.entry(index).map_err(Fault::widen)?;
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
                    .map_err(Fault::widen)
            }
        ))
        .await?;
        stack.budget().poll(host).map_err(Stop::fault)
    }

    /// An abrupt completion of a not-yet-started generator skips its body.
    pub fn discard(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        owner: ObjectId,
    ) -> Result<(), Fault<Infallible>> {
        let index = self
            .find(host, budget, owner, TransferWork::Guest)?
            .ok_or(Fault::InvalidState)?;
        self.remove(host, budget, owner, index, None)?;
        budget.release(Resource::Frames, 1)?;
        budget.poll(host).map_err(Stop::fault)
    }

    fn find(
        &self,
        host: &impl Cancellation,
        budget: &mut Budget,
        owner: ObjectId,
        work: TransferWork,
    ) -> Result<Option<usize>, Fault<Infallible>> {
        budget.poll(host).map_err(Stop::fault)?;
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
            if slot.0.as_ref().ok_or(Fault::InvalidState)?.owner == owner {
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
    ) -> Result<(), Fault<H::StackError>>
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
        let (mut values, mut memory) = match pin!(budget.storage(host, total, || {
            host.register_provider().registers(total)
        }))
        .await
        {
            Ok(reservation) => reservation,
            Err(error) => return Err(error.map_host(Into::into)),
        };
        let capacity = match self.stage_window(host, &mut memory, work, &saved, &plan, &mut values)
        {
            Ok(capacity) => capacity,
            Err(error) => return Err(error.widen()),
        };
        let entry = Entry {
            owner: saved.owner,
            children: [None; 2],
            context: saved.context,
            window: plan.window,
            values,
        };
        let result = if let Some(capacity) = capacity {
            let slots = match pin!(memory.extend_storage(host, capacity, || {
                host.suspension_provider().suspensions(capacity)
            }))
            .await
            {
                Ok(slots) => slots,
                Err(error) => return Err(error.map_host(Into::into)),
            };
            let slots = Storage::accepted(slots, capacity);
            self.extend(host, &mut memory, work, entry, slots)
        } else {
            self.append(entry, || work.charge(host, &mut memory, 1))
        };
        if let Err(error) = result {
            return Err(error.widen());
        }
        self.len = plan.len;
        memory.keep();
        Ok(())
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
        plan: &Insertion,
        values: &mut V,
    ) -> Result<Option<usize>, Fault<Infallible>> {
        let (arguments, registers) = plan
            .window
            .split_mut(values.as_mut())
            .ok_or(Fault::Capacity)?;
        for (dst, src) in arguments
            .iter_mut()
            .zip(saved.arguments)
            .chain(registers.iter_mut().zip(saved.registers))
        {
            budget.poll(host).map_err(Stop::fault)?;
            *dst = *src;
        }
        if plan.len <= self.capacity() {
            return Ok(None);
        }
        let capacity = budget.growth::<Slot<C, V>, _>(self.capacity(), plan.len, usize::MAX)?;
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
        mut slots: Storage<S>,
    ) -> Result<(), Fault<Infallible>> {
        let buffer = Slot::<C, _>::prepare_table(host, budget, &mut slots)?;
        let (prefix, tail) = buffer
            .split_at_mut_checked(self.len)
            .ok_or(Fault::Capacity)?;
        let last = tail.first_mut().ok_or(Fault::Capacity)?;
        self.transfer(host, budget, work, prefix)?;
        last.0 = Some(entry);
        self.slots = slots;
        Ok(())
    }

    /// Make the last budget check after obtaining the destination slot.
    fn append(
        &mut self,
        entry: Entry<C, V>,
        charge: impl FnOnce() -> Result<(), Stop>,
    ) -> Result<(), Fault<Infallible>> {
        let table = self.slots.write()?;
        let slot = table.get_mut(self.len).ok_or(Fault::Capacity)?;
        charge().map_err(Stop::fault)?;
        slot.0 = Some(entry);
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
        // Lengths have been checked. Reverse the entire move if
        // cancellation arrives before publication.
        source.swap_with_slice(prefix);
        if let Err(error) = budget
            .poll(host)
            .map_err(Stop::fault)
            .and_then(|()| budget.release(Resource::MemoryBytes, size_of_val(source)))
        {
            source.swap_with_slice(prefix);
            return Err(error);
        }
        Ok(())
    }

    fn remove(
        &mut self,
        host: &impl Cancellation,
        budget: &mut Budget,
        owner: ObjectId,
        index: usize,
        target: Option<(&mut [Value], usize)>,
    ) -> Result<(), Fault<Infallible>> {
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
        let total = entry.window.slots();
        let refund = if let Some((output, refund)) = target {
            let source = entry.values.as_ref();
            if source.len() != total || output.len() != total {
                return Err(Fault::Capacity);
            }
            for (dst, src) in output.iter_mut().zip(source) {
                budget.poll(host).map_err(Stop::fault)?;
                *dst = *src;
            }
            refund
        } else {
            0
        };
        let bytes = total
            .checked_mul(size_of::<Value>())
            .and_then(|n| n.checked_add(table_bytes))
            .and_then(|n| n.checked_add(refund))
            .ok_or(Fault::Overflow)?;
        budget.poll(host).map_err(Stop::fault)?;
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
    /// The VM knows which registers hold private indices. Only the
    /// arguments are unconditionally guest values.
    pub fn gc_frame(
        &mut self,
        id: u32,
        gc: &mut Gc<'_>,
        trace: impl FnOnce(&mut C, &mut [Value], &mut Gc<'_>) -> jillclimb_gc::Result,
    ) -> jillclimb_gc::Result {
        let i = usize::try_from(id).map_err(|_| Fault::Overflow)?;
        let frame = self
            .slots
            .write()?
            .get_mut(i)
            .and_then(|slot| slot.0.as_mut())
            .ok_or(Fault::InvalidState)?;
        frame.owner = gc.object(frame.owner)?;
        let (args, regs) = frame
            .window
            .split_mut(frame.values.as_mut())
            .ok_or(Fault::Capacity)?;
        for value in args {
            gc.check()?;
            *value = gc.value(*value)?;
        }
        trace(&mut frame.context, regs, gc)
    }

    pub fn gc_compact(&mut self, gc: &mut Gc<'_>, budget: &mut Budget) -> jillclimb_gc::Result {
        let mut len = 0usize;
        let slots = self.slots.write()?;
        for i in 0..self.len {
            gc.check()?;
            let id = u32::try_from(i).map_err(|_| Fault::Overflow)?;
            let frame = slots
                .get_mut(i)
                .and_then(|slot| slot.0.take())
                .ok_or(Fault::InvalidState)?;
            if gc.mapped(Space::Suspension, id)?.is_some() {
                slots.get_mut(len).ok_or(Fault::Capacity)?.0 = Some(frame);
                len = len.checked_add(1).ok_or(Fault::Overflow)?;
            } else {
                let bytes = frame
                    .window
                    .slots()
                    .checked_mul(size_of::<Value>())
                    .ok_or(Fault::Overflow)?;
                drop(frame);
                budget.release(Resource::Frames, 1)?;
                budget.release(Resource::MemoryBytes, bytes)?;
            }
        }
        if len == 0 {
            let bytes = size_of_val(slots);
            self.slots = Storage::empty();
            budget.release(Resource::MemoryBytes, bytes)?;
        }
        self.len = len;
        Ok(())
    }

    /// Reuse the owner index for each independent identity domain.
    /// Rows stay in snapshot order and none of these links are serialized.
    pub fn check_unique<H, R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        key: impl Fn(&C) -> Option<u32>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let mut index = Index::default();
        let slots = self
            .slots
            .write()?
            .get_mut(..self.len)
            .ok_or(Fault::Capacity)?;
        for at in 0..slots.len() {
            input.check()?;
            let entry = slots
                .get_mut(at)
                .and_then(|slot| slot.0.as_mut())
                .ok_or(SnapshotError::Invalid)?;
            entry.children = [None; 2];
            if let Some(id) = key(&entry.context) {
                index.insert(input, slots, at, id, |prior| key(&prior.context))?;
            }
        }
        Ok(())
    }

    /// Replace the uniqueness indexes with a permutation grouped by
    /// program. Only the two scratch words move; the snapshot order of
    /// frames and all their values remains unchanged.
    pub fn group_by<H, R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        key: impl Fn(&C) -> Option<u32>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let slots = self
            .slots
            .write()?
            .get_mut(..self.len)
            .ok_or(Fault::Capacity)?;
        for (i, slot) in slots.iter_mut().enumerate() {
            input.check()?;
            let entry = slot.0.as_mut().ok_or(SnapshotError::Invalid)?;
            // u32::MAX cannot be a valid ordinal in a u32-sized table.
            let group = key(&entry.context).unwrap_or(u32::MAX);
            let index = u32::try_from(i).map_err(|_| Fault::Overflow)?;
            entry.children = [NonZeroU32::new(group), NonZeroU32::new(index)];
        }
        jillclimb_index_sort::sort(
            slots,
            |slot| Some(&mut slot.0.as_mut()?.children),
            |a, b| {
                input.check()?;
                Ok(a.cmp(&b))
            },
        )
    }

    pub fn grouped_entry(&self, at: usize) -> Result<Saved<'_, C>, Fault<Infallible>> {
        let entry = self
            .slots
            .read()?
            .get(at)
            .and_then(|s| s.0.as_ref())
            .ok_or(Fault::Capacity)?;
        let [_, index] = entry.children;
        self.entry(usize::try_from(index.map_or(0, NonZeroU32::get)).map_err(|_| Fault::Overflow)?)
    }

    /// A realm can verify each continuation with temporary host storage
    /// before reserving its window. Links to other frames are checked against
    /// the already validated prefix while both reservations are still armed.
    pub async fn read_snapshot<H, R>(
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
        H: Host
            + SuspensionAccess<
                C,
                StackError = <H as Host>::Error,
                Values: RegisterHost<Registers = V>,
                Parked: SuspensionHost<C, V, Suspensions = S>,
            >,
        R: Reader,
    {
        let Table {
            capacity,
            len,
            mut frames,
        } = match Self::admit_table(host, budget, input) {
            Ok(Some(table)) => table,
            Ok(None) => return Ok(Self::new()),
            Err(error) => return Err(error),
        };
        let (slots, mut memory) = match pin!(frames.storage(host, capacity, || {
            host.suspension_provider().suspensions(capacity)
        }))
        .await
        {
            Ok(reservation) => reservation,
            Err(error) => return Err(error.map_host(Into::into).into()),
        };
        let mut slots = Storage::accepted(slots, capacity);
        if let Err(error) = Slot::<C, _>::prepare_table(host, &mut memory, &mut slots) {
            return Err(error.widen().into());
        }
        let mut staged = Self {
            slots,
            len: 0,
            slot: PhantomData,
        };
        let mut owners = Index::default();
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
                window,
                values,
            };
            staged.read_entry(input, entry, &validate, || memory.poll(host))?;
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

    /// Decode and validate through a single writable view. Check cancellation
    /// after obtaining the destination slot and before committing this entry.
    fn read_entry<H, R>(
        &mut self,
        input: &mut Decoder<'_, H, R>,
        mut entry: Entry<C, V>,
        validate: impl FnOnce(
            &mut Decoder<'_, H, R>,
            &Self,
            &Saved<'_, C>,
        ) -> Result<(), SnapshotError<H::Error, R::Error>>,
        poll: impl FnOnce() -> Result<(), Stop>,
    ) -> Result<(), SnapshotError<H::Error, R::Error>>
    where
        H: Host,
        R: Reader,
    {
        let (arguments, registers) = entry
            .window
            .split_mut(entry.values.as_mut())
            .ok_or(Fault::Capacity)?;
        for value in arguments.iter_mut() {
            *value = input.named_value("argument")?;
        }
        for value in registers.iter_mut() {
            *value = input.named_value("register")?;
        }
        validate(
            input,
            self,
            &Saved {
                owner: entry.owner,
                context: entry.context,
                arguments,
                registers,
            },
        )?;
        self.append(entry, poll).map_err(Fault::widen)?;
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
    fn admit_table<'a, H, R>(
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
        // The host's register buffer can affect alignment. Measure both slot
        // layouts rather than assuming the index always costs eight bytes.
        input.require_frame_table::<Option<Entry<C, V, ()>>, Slot<C, V>>(budget, capacity)?;
        let frames = budget.reserve(host, Resource::Frames, len)?;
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

impl<C, R> Slot<C, R> {
    /// Clear the new backing store and return the same checked view for transfer.
    fn prepare_table<'a, S>(
        host: &impl Cancellation,
        memory: &mut Budget,
        slots: &'a mut Storage<S>,
    ) -> Result<&'a mut [Self], Fault<Infallible>>
    where
        S: AsMut<[Self]>,
    {
        let buffer = slots.write()?;
        for slot in &mut *buffer {
            memory.poll(host).map_err(Stop::fault)?;
            slot.0 = None;
        }
        Ok(buffer)
    }
}

impl<C, R> Default for Slot<C, R> {
    fn default() -> Self {
        Self(None)
    }
}

/// Digital search over exact 32-bit identities. At most 32 links
/// can separate the root from a record, even for adversarial order.
#[derive(Default)]
struct Index {
    root: Option<usize>,
}

impl Index {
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
                .0
                .as_mut()
                .ok_or(SnapshotError::Invalid)?;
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

struct Entry<C, R, Links = [Option<NonZeroU32>; 2]> {
    owner: ObjectId,
    // Restore-only scratch: links (children are later rows), then a permutation.
    children: Links,
    context: C,
    window: WindowLayout,
    values: R,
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
    frames: Reservation<'a>,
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
