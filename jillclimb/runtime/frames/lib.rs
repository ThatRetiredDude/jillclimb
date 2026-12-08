//! Explicit guest call stack. Suspended callers hold flat, copyable cursors.

#![no_std]

use core::convert::Infallible;
use core::future::Future;
use core::ops::Range;
use core::pin::pin;

use jillclimb_policy::{Budget, Fault, Host, Reservation, Resource, Stop};
use jillclimb_value::Value;

/// Provide exact, exclusive, stable storage for the VM's cursor type.
/// Initial contents are ignored. The VM initializes every slot before use.
pub trait FrameHost<C>: Host
where
    C: Copy,
{
    type Frames: AsRef<[Frame<C>]> + AsMut<[Frame<C>]> + Send;
    type Registers: AsRef<[Value]> + AsMut<[Value]> + Send;

    fn frames(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::Frames, Self::Error>> + Send;
    fn registers(
        &self,
        slots: usize,
    ) -> impl Future<Output = Result<Self::Registers, Self::Error>> + Send;
}

/// Stack of one evaluation. The active frame is inline. Deeper calls use
/// two flat buffers for suspended callers and guest values.
pub struct Stack<'a, H, C>
where
    H: FrameHost<C>,
    C: Copy,
{
    budget: &'a mut Budget,
    active: Frame<C>,
    depth: usize,
    saved: Storage<H::Frames>,
    values: Storage<H::Registers>,
}

impl<'a, H, C> Stack<'a, H, C>
where
    H: FrameHost<C>,
    C: Copy,
{
    pub fn new(budget: &'a mut Budget) -> Self {
        Self {
            budget,
            active: Frame::default(),
            depth: 0,
            saved: Storage::new(),
            values: Storage::new(),
        }
    }

    pub const fn budget(&mut self) -> &mut Budget {
        self.budget
    }

    pub const fn is_empty(&self) -> bool {
        self.depth == 0
    }

    /// Push a guest function or a resumable builtin. All growth is charged
    /// while old buffers remain live. Until both requests succeed, the
    /// suspended callers and active frame are unchanged.
    pub fn push(
        &mut self,
        host: &H,
        context: C,
        registers: usize,
        args: Arguments<'_>,
    ) -> impl Future<Output = Result<(), Fault<H::Error>>> {
        self.enter(
            host,
            context,
            registers,
            Window::New(args),
            move |budget, added, refund| {
                let inputs = if let Arguments::Values(values) = args {
                    values
                } else {
                    &[]
                };
                let (values, registers) = added
                    .split_at_mut_checked(inputs.len())
                    .ok_or(Fault::Capacity)?;
                for (dst, src) in values.iter_mut().zip(inputs) {
                    budget.check(host)?;
                    *dst = *src;
                }
                Self::initialize(host, budget, registers)?;
                budget.release(Resource::MemoryBytes, refund)
            },
        )
    }

    /// Transfer the current frame's charge and storage to a tail call.
    /// Keep every suspended caller intact, including any borrowed arguments.
    pub async fn replace(
        &mut self,
        host: &H,
        context: C,
        registers: usize,
        args: Arguments<'_>,
    ) -> Result<(), Fault<H::Error>> {
        self.budget.check(host)?;
        let (_, parent) = self.parent()?;
        let (first, last, _) = self.active.window(Window::New(args))?;
        let count = last.checked_sub(first).ok_or(Fault::InvalidState)?;
        let next = parent.child(context, registers, Window::Resumed(count))?;
        let work = count.checked_add(registers).ok_or(Fault::Overflow)?;
        self.budget.charge(host, Resource::Fuel, work)?;
        let capacity =
            self.budget
                .growth::<Value, _>(self.values.capacity, next.end, usize::MAX)?;
        let live = self.active.end;
        let (mut values, mut charge) =
            pin!(
                self.values
                    .prepare(host, self.budget, live, capacity, |n| host.registers(n))
            )
            .await?;
        let source = match args {
            Arguments::Values(source) => TailSource::Values(source),
            Arguments::Registers { .. } | Arguments::Forward { .. } => {
                TailSource::Slots(first..last)
            }
        };
        next.stage_tail(
            host,
            &mut charge,
            values.as_mut().unwrap_or(&mut self.values),
            source,
        )
        .map_err(Fault::widen)?;
        if let Some(values) = values {
            charge.release(Resource::MemoryBytes, self.values.bytes)?;
            self.values = values;
        }
        charge.keep();
        self.active = next;
        self.budget.check(host)
    }

    /// Transfer one already charged frame from the realm's suspension table.
    /// After storage requests succeed, the synchronous commit fills arguments
    /// followed by registers, consumes the parked image and refunds the given
    /// superseded stack bytes together with the image's storage.
    pub fn resume<F>(
        &mut self,
        host: &H,
        context: C,
        arguments: usize,
        registers: usize,
        commit: F,
    ) -> impl Future<Output = Result<(), Fault<H::Error>>>
    where
        F: FnOnce(&mut Budget, &mut [Value], usize) -> Result<(), Fault<H::Error>>,
    {
        self.enter(host, context, registers, Window::Resumed(arguments), commit)
    }

    async fn enter<F>(
        &mut self,
        host: &H,
        context: C,
        registers: usize,
        window: Window<'_>,
        commit: F,
    ) -> Result<(), Fault<H::Error>>
    where
        F: FnOnce(&mut Budget, &mut [Value], usize) -> Result<(), Fault<H::Error>>,
    {
        let charge = match window {
            Window::New(_) => 1,
            Window::Resumed(_) => {
                if self.budget.used(Resource::Frames) <= self.depth {
                    return Err(Fault::InvalidState);
                }
                0
            }
        };
        let next = self.active.child(context, registers, window)?;
        let depth = self.depth.checked_add(1).ok_or(Fault::Overflow)?;
        let mut frame = self.budget.reserve(host, Resource::Frames, charge)?;
        let saved_capacity = next
            .caller_capacity(
                host,
                &mut frame,
                &self.active,
                self.depth,
                &self.saved,
                &self.values,
            )
            .map_err(Fault::widen)?;
        let saved_len = self.depth.saturating_sub(1);
        let (mut saved, mut saved_bytes) = pin!(self.saved.prepare(
            host,
            &mut frame,
            saved_len,
            saved_capacity,
            |n| { host.frames(n) }
        ))
        .await?;
        let value_capacity =
            saved_bytes.growth::<Value, _>(self.values.capacity, next.end, usize::MAX)?;
        let (mut values, mut value_bytes) = pin!(self.values.prepare(
            host,
            &mut saved_bytes,
            self.active.end,
            value_capacity,
            |n| host.registers(n),
        ))
        .await?;

        let (added, old_bytes) = self
            .active
            .stage_child(
                self.depth,
                next.end,
                self.saved.staged(saved.as_mut()),
                self.values.staged(values.as_mut()),
            )
            .map_err(Fault::widen)?;
        value_bytes.check(host)?;
        // Only unused capacity was touched. Commit the transfer before
        // publishing either replacement, with no further host accesses.
        commit(&mut value_bytes, added, old_bytes)?;
        if let Some(saved) = saved {
            self.saved = saved;
        }
        if let Some(values) = values {
            self.values = values;
        }
        value_bytes.keep();
        saved_bytes.keep();
        frame.keep();
        self.active = next;
        self.depth = depth;
        self.budget.check(host)
    }

    /// Prepare a native operation's work window once its size is known.
    /// Call depth, arguments and suspended frames remain unchanged.
    pub fn prepare(
        &mut self,
        host: &H,
        registers: usize,
    ) -> impl Future<Output = Result<(), Fault<H::Error>>> {
        self.expand(host, Expansion::Prepare(registers))
    }

    /// Extend a native work window to a strictly larger total size,
    /// preserving earlier registers and initializing only the added suffix.
    pub fn grow(
        &mut self,
        host: &H,
        registers: usize,
    ) -> impl Future<Output = Result<(), Fault<H::Error>>> {
        self.expand(host, Expansion::Grow(registers))
    }

    async fn expand(&mut self, host: &H, request: Expansion) -> Result<(), Fault<H::Error>> {
        self.budget.check(host)?;
        let start = self.active.end;
        if self.active.context.is_none() {
            return Err(Fault::InvalidState);
        }
        let current = start
            .checked_sub(self.active.start)
            .ok_or(Fault::InvalidState)?;
        let added = match request {
            Expansion::Prepare(size) if current == 0 => size,
            Expansion::Grow(size) if size > current => {
                size.checked_sub(current).ok_or(Fault::Overflow)?
            }
            Expansion::Prepare(_) | Expansion::Grow(_) => return Err(Fault::InvalidState),
        };
        let end = start.checked_add(added).ok_or(Fault::Overflow)?;
        self.budget.charge(host, Resource::Fuel, added)?;
        let capacity = self
            .budget
            .growth::<Value, _>(self.values.capacity, end, usize::MAX)?;
        let (mut values, mut charge) =
            pin!(
                self.values
                    .prepare(host, self.budget, start, capacity, |n| host.registers(n))
            )
            .await?;
        let buffer = values.as_mut().unwrap_or(&mut self.values).slots_mut()?;
        let window = buffer.get_mut(start..end).ok_or(Fault::Capacity)?;
        Self::initialize(host, &mut charge, window)?;
        if let Some(values) = values {
            charge.release(Resource::MemoryBytes, self.values.bytes)?;
            self.values = values;
        }
        charge.keep();
        self.active.end = end;
        self.budget.check(host)
    }

    fn initialize(
        host: &H,
        budget: &mut Budget,
        registers: &mut [Value],
    ) -> Result<(), Fault<H::Error>> {
        for register in registers {
            budget.check(host)?;
            *register = Value::Undefined;
        }
        budget.check(host)
    }

    /// Borrow only this frame's registers and read-only arguments.
    pub fn top(&mut self) -> Result<View<'_, C>, Fault<H::Error>> {
        let active = &mut self.active;
        let context = active.context.as_mut().ok_or(Fault::InvalidState)?;
        let slots = self.values.slots_mut()?;
        let (earlier, registers) = slots
            .get_mut(..active.end)
            .and_then(|live| live.split_at_mut_checked(active.start))
            .ok_or(Fault::Capacity)?;
        let arguments = earlier
            .get(active.args_start..active.args_end)
            .ok_or(Fault::Capacity)?;
        Ok(View {
            budget: self.budget,
            context,
            registers,
            arguments,
        })
    }

    /// Find an execution context through intervening native continuations.
    /// Visit only live frames, from the active one back toward the caller.
    pub fn nearest(
        &mut self,
        host: &H,
        select: impl Fn(&C) -> bool,
    ) -> Result<Option<&mut C>, Fault<H::Error>> {
        let Some(saved) = self.depth.checked_sub(1) else {
            self.budget.check(host)?;
            return Ok(None);
        };
        let callers = self
            .saved
            .slots_mut()?
            .get_mut(..saved)
            .ok_or(Fault::Capacity)?;
        for frame in core::iter::once(&mut self.active).chain(callers.iter_mut().rev()) {
            self.budget.charge(host, Resource::Fuel, 1)?;
            let context = frame.context.as_mut().ok_or(Fault::InvalidState)?;
            if select(context) {
                return Ok(Some(context));
            }
        }
        Ok(None)
    }

    /// Restore the caller and return the completed cursor. Retain charged
    /// buffer capacity for subsequent calls until the evaluation ends.
    pub fn pop(&mut self) -> Result<C, Fault<H::Error>> {
        let context = self.active.context.ok_or(Fault::InvalidState)?;
        let (depth, parent) = self.parent()?;
        self.budget.release(Resource::Frames, 1)?;
        self.depth = depth;
        self.active = parent;
        Ok(context)
    }

    /// Save a read-only image of the active frame, then leave it without
    /// refunding its charge. If saving fails or is dropped, the stack is intact.
    pub async fn park<F>(&mut self, save: F) -> Result<C, Fault<H::Error>>
    where
        F: AsyncFnOnce(&mut Budget, C, &[Value], &[Value]) -> Result<(), Fault<H::Error>>,
    {
        let (depth, parent) = self.parent()?;
        let view = self.top()?;
        let context = *view.context;
        pin!(save(view.budget, context, view.arguments, view.registers)).await?;
        self.depth = depth;
        self.active = parent;
        Ok(context)
    }

    fn parent(&mut self) -> Result<(usize, Frame<C>), Fault<H::Error>> {
        let depth = self.depth.checked_sub(1).ok_or(Fault::InvalidState)?;
        let parent = if let Some(slot) = depth.checked_sub(1) {
            let caller = self.saved.slots_mut()?.get(slot).ok_or(Fault::Capacity)?;
            if caller.context.is_none() || caller.end > self.active.start {
                return Err(Fault::InvalidState);
            }
            *caller
        } else {
            Frame::default()
        };
        Ok((depth, parent))
    }
}

impl<H, C> Drop for Stack<'_, H, C>
where
    H: FrameHost<C>,
    C: Copy,
{
    fn drop(&mut self) {
        // Budget latches invalid releases. Cleanup attempts every refund,
        // including if execution stopped or the owning future was dropped.
        let _frames = self
            .budget
            .release::<Infallible>(Resource::Frames, self.depth);
        let _saved = self
            .budget
            .release::<Infallible>(Resource::MemoryBytes, self.saved.bytes);
        let _values = self
            .budget
            .release::<Infallible>(Resource::MemoryBytes, self.values.bytes);
    }
}

pub struct View<'a, C> {
    pub budget: &'a mut Budget,
    pub context: &'a mut C,
    pub registers: &'a mut [Value],
    pub arguments: &'a [Value],
}

#[derive(Clone, Copy, Debug)]
pub enum Arguments<'a> {
    /// Copy externally supplied arguments into the guest stack.
    Values(&'a [Value]),
    /// Borrow consecutive registers of the suspended caller.
    Registers { first: usize, count: usize },
    /// Forward the caller's arguments after skipping a prefix. Missing
    /// arguments, as in `fn.call()`, produce an empty list.
    Forward { skip: usize },
}

/// Opaque host storage slot. Offsets remain valid as the stack grows.
#[derive(Clone, Copy)]
pub struct Frame<C> {
    context: Option<C>,
    args_start: usize,
    args_end: usize,
    start: usize,
    end: usize,
}

impl<C> Frame<C> {
    fn child<E>(&self, context: C, registers: usize, window: Window<'_>) -> Result<Self, Fault<E>> {
        let (args_start, args_end, start) = self.window(window)?;
        let end = start.checked_add(registers).ok_or(Fault::Overflow)?;
        Ok(Self {
            context: Some(context),
            args_start,
            args_end,
            start,
            end,
        })
    }

    /// Charge the new window before choosing a caller capacity. If both
    /// buffers must grow, leave room for the minimum replacement value
    /// buffer. Admission polls the host but cannot raise its storage error.
    fn caller_capacity<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        parent: &Self,
        callers: usize,
        saved: &Storage<H::Frames>,
        values: &Storage<H::Registers>,
    ) -> Result<usize, Fault<Infallible>>
    where
        C: Copy,
        H: FrameHost<C>,
    {
        let added = self
            .end
            .checked_sub(parent.end)
            .ok_or(Fault::InvalidState)?;
        budget
            .spend(host, Resource::Fuel, added)
            .map_err(Stop::fault)?;
        if callers <= saved.capacity {
            return Ok(saved.capacity);
        }
        let minimum = if self.end > values.capacity {
            self.end
                .checked_mul(size_of::<Value>())
                .ok_or(Fault::Overflow)?
        } else {
            0
        };
        let mut pending = budget
            .reserve_live(host, Resource::MemoryBytes, minimum)
            .map_err(Stop::fault)?;
        pending.growth::<Self, _>(saved.capacity, callers, usize::MAX)
    }

    /// Save the caller outside the live range. Lend only the new value
    /// window to the transfer, with the refund due on success.
    fn stage_child<'a, S, V>(
        &self,
        callers: usize,
        end: usize,
        Staged {
            storage: saved,
            refund: old_saved,
        }: Staged<'_, S>,
        Staged {
            storage: values,
            refund: old_values,
        }: Staged<'a, V>,
    ) -> Result<(&'a mut [Value], usize), Fault<Infallible>>
    where
        C: Copy,
        S: AsMut<[Self]>,
        V: AsMut<[Value]>,
    {
        if let Some(last) = callers.checked_sub(1) {
            let slots = saved.slots_mut()?;
            *slots.get_mut(last).ok_or(Fault::Capacity)? = *self;
        }
        let refund = old_saved.checked_add(old_values).ok_or(Fault::Overflow)?;
        let buffer = values.slots_mut()?;
        let added = buffer.get_mut(self.end..end).ok_or(Fault::Capacity)?;
        Ok((added, refund))
    }

    /// Recheck both windows in the same mutable view. Size the destination
    /// from the actual source so each move fits, including overlapping tails.
    fn stage_tail<H>(
        &self,
        host: &H,
        budget: &mut Budget,
        values: &mut Storage<H::Registers>,
        source: TailSource<'_>,
    ) -> Result<(), Fault<Infallible>>
    where
        C: Copy,
        H: FrameHost<C>,
    {
        let slots = values.slots_mut()?;
        let output = slots
            .get_mut(self.args_start..self.end)
            .ok_or(Fault::Capacity)?;
        let count = match &source {
            TailSource::Values(args) => args.len(),
            TailSource::Slots(range) => range.len(),
        };
        let (inputs, locals) = output.split_at_mut_checked(count).ok_or(Fault::Capacity)?;
        budget.poll(host).map_err(Stop::fault)?;
        match source {
            TailSource::Values(args) => {
                inputs.copy_from_slice(args);
                locals.fill(Value::Undefined);
            }
            TailSource::Slots(range) => {
                slots.get(range.clone()).ok_or(Fault::Capacity)?;
                slots.copy_within(range, self.args_start);
                slots
                    .get_mut(self.start..self.end)
                    .ok_or(Fault::Capacity)?
                    .fill(Value::Undefined);
            }
        }
        Ok(())
    }

    fn window<E>(&self, window: Window<'_>) -> Result<(usize, usize, usize), Fault<E>> {
        match window {
            Window::New(Arguments::Values(values)) => self.inline(values.len()),
            Window::Resumed(count) => self.inline(count),
            Window::New(Arguments::Registers { first, count }) => {
                let begin = self.start.checked_add(first).ok_or(Fault::Overflow)?;
                let end = begin.checked_add(count).ok_or(Fault::Overflow)?;
                if self.context.is_none() || end > self.end {
                    return Err(Fault::InvalidState);
                }
                Ok((begin, end, self.end))
            }
            Window::New(Arguments::Forward { skip }) => {
                if self.context.is_none() {
                    return Err(Fault::InvalidState);
                }
                let start = self.args_start.saturating_add(skip).min(self.args_end);
                Ok((start, self.args_end, self.end))
            }
        }
    }

    fn inline<E>(&self, count: usize) -> Result<(usize, usize, usize), Fault<E>> {
        let end = self.end.checked_add(count).ok_or(Fault::Overflow)?;
        Ok((self.end, end, end))
    }
}

impl<C> Default for Frame<C> {
    fn default() -> Self {
        Self {
            context: None,
            args_start: 0,
            args_end: 0,
            start: 0,
            end: 0,
        }
    }
}

struct Storage<B> {
    buffer: Option<B>,
    capacity: usize,
    bytes: usize,
}

impl<B> Storage<B> {
    const fn new() -> Self {
        Self {
            buffer: None,
            capacity: 0,
            bytes: 0,
        }
    }

    const fn staged<'a>(&'a mut self, replacement: Option<&'a mut Self>) -> Staged<'a, B> {
        if let Some(storage) = replacement {
            Staged {
                storage,
                refund: self.bytes,
            }
        } else {
            Staged {
                storage: self,
                refund: 0,
            }
        }
    }

    fn slots_mut<T, E>(&mut self) -> Result<&mut [T], Fault<E>>
    where
        B: AsMut<[T]>,
    {
        let slots = if let Some(buffer) = &mut self.buffer {
            buffer.as_mut()
        } else {
            &mut []
        };
        if slots.len() != self.capacity {
            return Err(Fault::Capacity);
        }
        Ok(slots)
    }

    async fn prepare<'a, H, T, F>(
        &mut self,
        host: &H,
        budget: &'a mut Budget,
        live: usize,
        capacity: usize,
        request: impl FnOnce(usize) -> F + Send,
    ) -> Result<(Option<Self>, Reservation<'a>), Fault<H::Error>>
    where
        H: Host,
        T: Copy,
        B: AsRef<[T]> + AsMut<[T]>,
        F: Future<Output = Result<B, H::Error>> + Send,
    {
        if capacity == self.capacity {
            return Ok((None, budget.reserve(host, Resource::MemoryBytes, 0)?));
        }
        budget.charge(host, Resource::Fuel, live)?;
        let (buffer, mut charge) =
            pin!(budget.storage(host, capacity, || request(capacity))).await?;
        let bytes = capacity
            .checked_mul(size_of::<T>())
            .ok_or(Fault::Overflow)?;
        let mut next = Self {
            buffer: Some(buffer),
            capacity,
            bytes,
        };
        let source = self.slots_mut()?.get(..live).ok_or(Fault::Capacity)?;
        let target = next.slots_mut()?.get_mut(..live).ok_or(Fault::Capacity)?;
        for (dst, src) in target.iter_mut().zip(source) {
            charge.check(host)?;
            *dst = *src;
        }
        Ok((Some(next), charge))
    }
}

struct Staged<'a, B> {
    storage: &'a mut Storage<B>,
    refund: usize,
}

#[derive(Clone, Copy)]
enum Window<'a> {
    New(Arguments<'a>),
    Resumed(usize),
}

enum TailSource<'a> {
    Values(&'a [Value]),
    Slots(Range<usize>),
}

enum Expansion {
    Prepare(usize),
    Grow(usize),
}
